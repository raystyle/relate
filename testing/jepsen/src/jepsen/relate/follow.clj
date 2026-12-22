(ns jepsen.relate.follow
  "The follower lane (ADR-1008): one writer container and N follower
  containers on ONE store (the shared /data volume). The writer is the
  stock `relate serve`; each follower is `relate serve --read-only=live`
  on the same store, tailing the writer's WAL (ADR-0137) and holding no
  lease, so two containers can share the volume.

  Clients: the first threads write (set adds over Bolt to the writer, the
  set workload's own statements), the last N threads each read ONE
  follower in a loop (`:follow-read`, the whole id set). One reader per
  follower makes that follower's reads a total order, so the monotonic
  check needs no concurrency reasoning.

  Faults: the writer's kill -9 / restart on a store checkpointing every 5s
  (the mid-checkpoint schedule, reused as is), plus a follower restart
  (`:follower-restart`) at the head of each cycle. The cycle ends on the
  writer's recovery, as workload.clj's stop-faults-phase requires.

  Checked (what ADR-1008 states):

  1. monotonic reads: a follower's read never lacks an id its previous
     read showed, restarts and checkpoints included;
  2. no phantoms: every id a follower ever showed is in the writer's
     final recovered state (a follower never shows what the writer's
     recovery lost);
  3. convergence: after the last fault each follower reaches the writer's
     final state within a deadline.

  REL8-4098 is the known open defect behind (1) and (2): the follower
  applies frames past the writer's durable position and its gap check
  compares length and LSN only. The lane pins that as an EXPECTED
  FAILURE: with the pin on, the lane is green only while a violation of
  (1) or (2) is observed, and red the moment neither reproduces — the
  signal to remove the pin. Convergence (3) is never pinned."
  (:require [clojure.set :as set]
            [jepsen [checker :as checker]
                    [client :as client]
                    [generator :as gen]
                    [nemesis :as nemesis]]
            [jepsen.relate [checker :as cc]
                               [client :as c]
                               [docker :as docker]
                               [nemesis :as cnem]
                               [schedule :as schedule]
                               [set :as set-workload]
                               [util :as util]
                               [workload :as w]])
  (:import (org.neo4j.driver Driver Record Session)))

(def ^:const known-defect
  "The open ticket the pinned expected failure names."
  "REL8-4098")

(def ^:const converge-deadline-secs
  "How long a follower may take to reach the writer's final state after
  the last recovery."
  60)

(def ^:const fault-cycle
  "The lane's fault cycle: a follower restart, the writer's kill -9, the
  writer's restart — last, so the DB is up whenever the time limit cuts."
  [:follower-restart :start :stop])

(defn fault-spec
  "The lane's fault spec: the mid-checkpoint schedule row (kill jitter
  over a 5s checkpoint period, rotation evidence) with this lane's cycle.
  The power-off rig reads no manifest through docker, so it keeps the
  jitter and the interval and drops the rotation evidence, and demands
  the clear-cache fault before every crash instead."
  [poweroff?]
  (let [row (assoc (schedule/row :mid-checkpoint) :cycle fault-cycle)]
    (if poweroff?
      (-> row (dissoc :checkpoint-evidence?) (assoc :cache-clear-required? true))
      row)))

(defn container-followers
  "Followers as their own containers on the shared volume (the kill -9
  rig): start/stop are docker start/kill, and they outlive the writer."
  [{:keys [follower-containers follower-uris]}]
  {:n (count follower-containers) :uris follower-uris :survives-writer? true
   :start! (fn [k] (docker/run "start" (nth follower-containers k)))
   :stop!  (fn [k] (docker/try-run "kill" (nth follower-containers k)))
   :log    (fn [k] (docker/logs-record (nth follower-containers k)))})

(def ^:private follower-base-port 7688)

(defn exec-followers
  "Followers as extra `serve --read-only=live` processes INSIDE the
  writer's container (the lazyfs power-off rig, where the FUSE mount
  cannot be shared across containers): start/stop are docker exec, the
  pid in a file. A power-off kills them with the container, so the
  nemesis restarts them after every writer recovery."
  [{:keys [db-container store-path follower-count auth-user auth-password]}]
  (let [pid  #(str "/tmp/follower-" % ".pid")
        logf #(str "/tmp/follower-" % ".log")]
    {:n follower-count :survives-writer? false
     :uris (mapv #(str "bolt://db:" (+ follower-base-port %)) (range follower-count))
     :start! (fn [k]
               (docker/run "exec" "-d" db-container "sh" "-c"
                           (str "echo $$ > " (pid k) "; exec /bin/relate serve"
                                " --host 0.0.0.0 --database " store-path
                                " --bolt " (+ follower-base-port k)
                                " --read-only=live --auth " auth-user ":" auth-password
                                " --bolt-identity Neo4j/5.26.0 > " (logf k) " 2>&1")))
     :stop!  (fn [k]
               (docker/try-run "exec" db-container "sh" "-c"
                               (str "kill -9 $(cat " (pid k) ") 2>/dev/null; rm -f " (pid k))))
     :log    (fn [k] (or (docker/try-run "exec" db-container "cat" (logf k)) ""))}))

(defn- thread-of [test op] (mod (:process op) (:concurrency test)))

(defn- follower-index
  "Which follower this reader thread owns: the last N threads read the
  N followers in order."
  [test op n-followers]
  (- (thread-of test op) (- (:concurrency test) n-followers)))

(defn- ids-of
  [^Driver driver]
  (with-open [^Session session (.session driver)]
    (set (map (fn [^Record r] (.asLong (.get r "id")))
              (.list (.run session w/set-read-statement))))))

(defrecord FollowClient [writer followers uri follower-uris user password]
  client/Client
  (open! [this _test _node]
    (let [w  (c/driver* uri user password)
          fs (mapv #(c/driver* % user password) follower-uris)]
      (c/assert-identity! (c/server-agent w))
      (doseq [f fs] (c/assert-identity! (c/server-agent f)))
      (assoc this :writer w :followers fs)))
  (setup! [this _test])
  (invoke! [this test op]
    (case (:f op)
      :add (c/explicit-txn! {:driver writer} op
                            (fn [tx]
                              (.consume (.run tx w/set-add-statement
                                              (c/bolt-params {"id" (long (:value op))})))
                              [:commit (:value op)]))
      :read (c/final-read! {:driver writer} op
                           (fn [d] {:ids (ids-of d)}))
      ;; A read has no effect, so any failure is a definitive :fail.
      :follow-read
      (let [k (follower-index test op (count followers))]
        (try (assoc op :type :ok
                    :value {:follower k :ids (ids-of (nth followers k))})
             (catch Throwable t
               (assoc op :type :fail :error (.getMessage t)))))
      :converge
      (let [k        (:value op)
            deadline (+ (System/currentTimeMillis) (* 1000 converge-deadline-secs))
            target   (ids-of writer)]
        (loop []
          (let [seen (try (ids-of (nth followers k)) (catch Throwable _ nil))]
            (cond
              (= seen target)
              (assoc op :type :ok :value {:follower k :converged? true
                                          :count (count seen)})
              (> (System/currentTimeMillis) deadline)
              (assoc op :type :ok
                     :value {:follower k :converged? false
                             :count (count seen) :writer-count (count target)
                             :missing (vec (take 10 (sort (set/difference target (or seen #{})))))
                             :extra   (vec (take 10 (sort (set/difference (or seen #{}) target))))})
              :else (do (Thread/sleep 500) (recur))))))))
  (teardown! [this _test])
  (close! [this _test]
    (util/close-quietly! writer)
    (doseq [f followers] (util/close-quietly! f)))
  client/Reusable
  (reusable? [this _test] true))

(defn- restart-follower!
  "Stops follower k, starts it again and gates on its wire. The :fired?
  evidence says the follower came back."
  [{:keys [followers] :as opts} op k]
  (try
    ((:stop! followers) k)
    ((:start! followers) k)
    ((:wait-up (:impl opts)) (nth (:uris followers) k)
                             (:auth-user opts) (:auth-password opts) 60)
    (assoc op :type :info :value {:fired? true :follower k})
    (catch Throwable t
      (assoc op :type :info :value {:fired? false :follower k
                                    :error (.getMessage t)}))))

(defn- restart-lost-followers!
  "After a writer recovery on a rig where a crash takes the followers
  along (exec followers), start them again and gate on their wires."
  [{:keys [followers] :as opts}]
  (when-not (:survives-writer? followers)
    (dotimes [k (:n followers)]
      (try ((:stop! followers) k)
           ((:start! followers) k)
           ((:wait-up (:impl opts)) (nth (:uris followers) k)
                                    (:auth-user opts) (:auth-password opts) 60)
           (catch Throwable _ nil)))))

(defn follow-nemesis
  "The writer's nemesis (the container kill -9, or the lazyfs power-off
  when `:poweroff?`) plus the follower restart (`:follower-restart`, one
  follower per op, round robin; evidence key :fired?)."
  [opts]
  (let [writer (if (:poweroff? opts)
                 (cnem/poweroff-nemesis opts)
                 (cnem/container-nemesis opts))
        next!  (atom -1)]
    (reify nemesis/Nemesis
      (setup! [this _test] this)
      (invoke! [_ test op]
        (case (:f op)
          :follower-restart
          (restart-follower! opts op (mod (swap! next! inc) (:n (:followers opts))))
          :stop
          (let [done (nemesis/invoke! writer test op)]
            (restart-lost-followers! opts)
            done)
          (nemesis/invoke! writer test op)))
      (teardown! [this _test]))))

(defn- reads-by-follower
  [history]
  (->> history
       (filter #(and (= :follow-read (:f %)) (= :ok (:type %))))
       (group-by #(get-in % [:value :follower]))))

(defn monotonic-reads
  "Per follower, in completion order: every read contains every id the
  previous read showed. A violation names the vanished ids."
  []
  (reify checker/Checker
    (check [_ _test history _opts]
      (let [violations
            (for [[k reads] (reads-by-follower history)
                  [a b] (partition 2 1 (sort-by :index reads))
                  :let [gone (set/difference (get-in a [:value :ids])
                                             (get-in b [:value :ids]))]
                  :when (seq gone)]
              {:follower k :index (:index b) :vanished (vec (take 10 (sort gone)))
               :count (count gone)})]
        {:valid? (empty? violations)
         :reads (count (mapcat val (reads-by-follower history)))
         :violations (vec (take 10 violations))
         :violation-count (count violations)}))))

(defn no-phantoms
  "Every id any follower ever showed is in the writer's final state."
  []
  (reify checker/Checker
    (check [_ _test history _opts]
      (let [final (first (filter #(and (= :read (:f %)) (= :ok (:type %))) history))
            shown (reduce set/union #{} (map #(get-in % [:value :ids])
                                             (mapcat val (reads-by-follower history))))]
        (if-not final
          {:valid? false :error "no final read of the writer"}
          (let [phantoms (set/difference shown (get-in final [:value :ids]))]
            {:valid? (empty? phantoms)
             :shown (count shown)
             :phantoms (vec (take 20 (sort phantoms)))
             :phantom-count (count phantoms)}))))))

(defn convergence
  "After the last fault every follower reached the writer's final set."
  [n-followers]
  (reify checker/Checker
    (check [_ _test history _opts]
      (let [ops (filter #(and (= :converge (:f %)) (= :ok (:type %))) history)
            by-k (into {} (map (juxt #(get-in % [:value :follower]) :value)) ops)
            bad (for [k (range n-followers)
                      :let [v (get by-k k)]
                      :when (not (:converged? v))]
                  (assoc (select-keys v [:missing :extra :count :writer-count])
                         :follower k)
                  )]
        {:valid? (empty? bad)
         :followers-checked (count by-k)
         :not-converged (vec bad)}))))

(defn expected-failure
  "Wraps the pair of checks REL8-4098 explains. With `pinned?`, the
  wrapper is valid only while at least one inner check is violated
  (the known defect reproduces) and invalid when both pass — the pin must
  then be removed. Without it the inner verdicts stand."
  [pinned? inner]
  (reify checker/Checker
    (check [_ test history opts]
      (let [results (into {} (map (fn [[k c]] [k (checker/check c test history opts)])) inner)
            violated? (boolean (some #(false? (:valid? %)) (vals results)))]
        (if pinned?
          (assoc results
                 :expected-failure known-defect
                 :violation-observed? violated?
                 :valid? (if violated?
                           true
                           false)
                 :note (if violated?
                         (str known-defect " reproduces, as pinned")
                         (str known-defect " no longer reproduces: remove the pin")))
          (assoc results :valid? (not violated?)))))))

(defn workload
  "The follow lane's pieces. opts wants :concurrency, :time-limit,
  :nemesis-interval, :follower-containers, :follower-uris, :uri and the
  credentials, :impl, :pin-known-defect?."
  [{:keys [followers concurrency pin-known-defect? poweroff?] :as opts}]
  (let [follower-uris (:uris followers)
        n   (:n followers)
        nw  (- (or concurrency 5) n)
        ctr (atom 0)
        adds (->> (repeatedly #(swap! ctr inc))
                  (map (fn [i] {:type :invoke :f :add :value i}))
                  (gen/stagger 0.05))
        reads (gen/stagger 0.1 (repeat {:type :invoke :f :follow-read}))]
    {:name "relate-follow"
     :client (->FollowClient nil nil (:uri opts) follower-uris
                             (:auth-user opts) (:auth-password opts))
     :nemesis (follow-nemesis opts)
     :generator (gen/phases
                 (w/limited (gen/reserve nw adds reads)
                            (assoc opts :fault-cycle fault-cycle))
                 (w/stop-faults-phase fault-cycle)
                 (gen/clients (gen/once {:type :invoke :f :read}))
                 (gen/clients (mapv (fn [k] {:type :invoke :f :converge :value k})
                                    (range n))))
     :checker (checker/compose
               {:stats (checker/stats)
                :followers (expected-failure
                            pin-known-defect?
                            {:monotonic (monotonic-reads)
                             :no-phantoms (no-phantoms)})
                :convergence (convergence n)
                :fault-evidence (cc/fault-evidence (fault-spec poweroff?))})}))
