(ns jepsen.relate.http-tx-scenarios
  "The HTTP managed-transaction scenarios (REL8-3451): the cases a
  random Jepsen history cannot pin, driven deterministically over the
  four tx routes (ADR-0237, ADR-0435; docs/api/http/spec.md):

    1. happy       begin (with a statement) → run → commit: 201, 200, 200
                   and the write is visible to an auto-commit read
    2. rollback    begin → DELETE: 201, 202 and nothing persisted
    3. busy lease  a slow statement holds the lease; a concurrent run,
                   commit or rollback on the same id answers the generic
                   404/42000; the slow statement still completes and
                   the transaction is usable and commits afterwards
    4. expiry      an id idle past the server's idle timeout answers
                   404 with 42N90 (or the generic 42000 when an earlier
                   operation's sweep already reclaimed it), and the id
                   is gone for good: the next use is 404/42000

  The expiry case needs a short idle timeout on the DB node
  (RELATE_TX_IDLE_TIMEOUT_SECS, wired through docker-compose.yml); the
  wrapper run-http-tx.sh sets it. Run (control container, DB up):

    clojure -M:http-tx [http-uri user password idle-timeout-secs]

  idle-timeout-secs must be a positive integer (it is how long the
  expiry scenario waits). Exit 0 = every scenario held; 1 = a scenario
  failed (printed); 254 = a bad argument (named on stdout). A refused
  begin ends its scenario with that one FAIL line; the later scenarios
  still run."
  (:require [jepsen.relate.http-client :as hc]
            [jepsen.relate.workload :as wl]))

(def ^:private scenario-label "TxScenario")

(def ^:private slow-statement
  "A statement long enough to hold the lease while a second request
  arrives: a 4M-row cross product folded to one count."
  "UNWIND range(1, 2000) AS a UNWIND range(1, 2000) AS b RETURN count(*) AS n")

(defn- check!
  "Records one assertion; returns true when it held."
  [failures label ok? detail]
  (if ok?
    (println "  ok  " label)
    (do (println "  FAIL" label "—" detail)
        (swap! failures conj label)))
  ok?)

(def ^:private count-statement
  "The count of this run's scenario nodes with `$id`."
  (str "MATCH (n:" scenario-label " {id: $id}) RETURN count(n) AS n"))

(def ^:private create-statement
  "The write every scenario's begin carries, keyed by `$id`."
  (str "CREATE (:" scenario-label " {id: $id})"))

(defn- count-rows
  "The auto-commit count of this run's scenario nodes with `id`."
  [conn id]
  (-> (hc/post-statement! conn count-statement {"id" id})
      (get-in [:data :values 0 0])))

(defn- error-code [body] (get-in body [:errors 0 :code]))

(defn- unknown-id?
  "True for a 404 answer to an unknown, closed or leased id: the generic
  42000 by default, or any of `codes` (the idle-expiry answer also allows
  42N90)."
  ([answer] (unknown-id? answer #{"42000"}))
  ([answer codes]
   (and (= 404 (:status answer)) (contains? codes (error-code (:body answer))))))

(defn- parse-idle-secs
  "The idle-timeout argument as a positive long. Anything else throws an
  ex-info naming the argument and the bad value, so a typo fails at the
  parse and not as a nil inside the expiry scenario."
  [raw]
  (let [secs (parse-long raw)]
    (if (and secs (pos? secs))
      secs
      (throw (ex-info (str "idle-timeout-secs must be a positive integer, got "
                           (pr-str raw))
                      {:argument "idle-timeout-secs" :value raw})))))

(defn- with-begin!
  "Opens this scenario's transaction (`<stamp>-<label>`, the label from
  the scenario table via ctx; one CREATE) and
  calls `body` with {:id :begun :tx}. A refused begin records one FAIL
  line and runs nothing, so it never cascades into runs and commits
  against a nil id."
  [conn failures {:keys [stamp label]} body]
  (let [id    (str stamp "-" label)
        begun (hc/tx-begin* conn create-statement {"id" id})
        tx    (hc/tx-id (:body begun))]
    (when (check! failures (str label ": begin answers 201 with a transaction id")
                  (and (= 201 (:status begun)) tx) (pr-str begun))
      (body {:id id :begun begun :tx tx}))))

(defn- happy! [conn failures ctx]
  (with-begin! conn failures ctx
    (fn [{:keys [id tx]}]
      (let [run (hc/tx-run* conn tx count-statement {"id" id})]
        (check! failures "run sees the transaction's own write"
                (and (= 200 (:status run))
                     (= 1 (get-in (:body run) [:data :values 0 0])))
                (pr-str run)))
      (check! failures "the write is invisible before commit"
              (= 0 (count-rows conn id)) "visible too early")
      (let [done (hc/tx-commit* conn tx)]
        (check! failures "commit answers 200" (= 200 (:status done)) (pr-str done)))
      (check! failures "the write is visible after commit"
              (= 1 (count-rows conn id)) "not visible"))))

(defn- rollback! [conn failures ctx]
  (with-begin! conn failures ctx
    (fn [{:keys [id tx]}]
      (let [gone (hc/tx-rollback* conn tx)]
        (check! failures "rollback answers 202" (= 202 (:status gone)) (pr-str gone)))
      (check! failures "nothing persisted" (= 0 (count-rows conn id)) "write survived")
      (let [again (hc/tx-commit* conn tx)]
        (check! failures "a closed id answers 404/42000"
                (unknown-id? again) (pr-str again))))))

(defn- busy! [conn failures ctx]
  (with-begin! conn failures ctx
    (fn [{:keys [id tx]}]
      (let [slow (future (hc/tx-run* conn tx slow-statement nil))]
        (Thread/sleep 400)
        (let [run  (hc/tx-run* conn tx wl/probe-statement nil)
              done (hc/tx-commit* conn tx)
              gone (hc/tx-rollback* conn tx)]
          (check! failures "a concurrent run answers 404/42000 while the lease is out"
                  (unknown-id? run) (pr-str run))
          (check! failures "a concurrent commit answers 404/42000"
                  (unknown-id? done) (pr-str done))
          (check! failures "a concurrent rollback answers 404/42000"
                  (unknown-id? gone) (pr-str gone)))
        (let [slow-result @slow]
          (check! failures "the slow statement still completes with 200"
                  (= 200 (:status slow-result)) (pr-str slow-result))))
      (let [done (hc/tx-commit* conn tx)]
        (check! failures "the transaction survived the refused calls and commits"
                (= 200 (:status done)) (pr-str done)))
      (check! failures "its write is visible" (= 1 (count-rows conn id)) "missing"))))

(defn- expiry! [conn failures {:keys [idle-secs] :as ctx}]
  (with-begin! conn failures ctx
    (fn [{:keys [id begun tx]}]
      (check! failures "begin advertises an expiry"
              (some? (get-in (:body begun) [:transaction :expires]))
              (pr-str (:body begun)))
      (println (str "  waiting " (+ idle-secs 1) "s for the id to idle out"))
      (Thread/sleep (long (* 1000 (+ idle-secs 1))))
      (let [late (hc/tx-run* conn tx wl/probe-statement nil)]
        (check! failures "an idle-expired id answers 404 with 42N90 (or 42000 if swept)"
                (unknown-id? late #{"42N90" "42000"})
                (pr-str late)))
      (let [again (hc/tx-commit* conn tx)]
        (check! failures "the expired id is gone for good: 404/42000"
                (unknown-id? again) (pr-str again)))
      (check! failures "the expired transaction's write was rolled back"
              (= 0 (count-rows conn id)) "write survived expiry"))))

(def ^:private scenario-table
  "The scenarios in run order — [label header run-fn], each called as
  (run-fn conn failures ctx) with ctx {:stamp :idle-secs :label}. Label
  and header are spelled here only; `run-scenario!` walks a row."
  [["happy" "happy path" happy!]
   ["rollback" "rollback" rollback!]
   ["busy" "concurrent lease" busy!]
   ["expiry" "idle expiry" expiry!]])

(defn- run-scenario!
  "Prints one row's header and runs it with its label in ctx."
  [conn failures ctx [label header run!]]
  (println (str "== " header))
  (run! conn failures (assoc ctx :label label)))

(defn -main
  [& args]
  (when (contains? (set args) "--help")
    (println "usage: clojure -M:http-tx [http-uri user password idle-timeout-secs]")
    (System/exit 0))
  (let [[uri user password idle] (case (count args)
                                   0 ["http://db:7474" "jepsen" "jepsen" "2"]
                                   4 args
                                   (do (println "expected 0 or 4 args:"
                                                "[http-uri user password idle-timeout-secs]")
                                       (System/exit 254)))
        idle-secs (try (parse-idle-secs idle)
                       (catch clojure.lang.ExceptionInfo e
                         (println "Error:" (ex-message e))
                         (System/exit 254)))
        conn      (hc/conn* uri user password)
        failures  (atom [])
        ctx       {:stamp (str "s" (System/currentTimeMillis)) :idle-secs idle-secs}]
    (hc/probe! uri user password)
    (doseq [row scenario-table]
      (run-scenario! conn failures ctx row))
    (if (empty? @failures)
      (do (println "\nall scenarios held") (System/exit 0))
      (do (println "\nFAILED:" @failures) (System/exit 1)))))
