(ns jepsen.relate.write-skew
  "The write-skew probe: the classic 'at least one of two doctors stays
  on call' shape, run on purpose to show that Relate's snapshot
  isolation ADMITS write skew (Adya G2-item). It is the counterpart of
  the counter and bank lanes, whose read sets are subsets of their
  write sets and so serialize: here the read set is LARGER than the
  write set, the write sets are disjoint, first-committer-wins aborts
  neither transaction, and the invariant breaks.

  One Jepsen op = one ROUND: a fresh pair of :Doctor nodes (both on
  call), then two explicit Bolt transactions run concurrently from two
  sessions of the client's driver. Each transaction BEGINs, reads BOTH
  doctors on its pinned snapshot, waits at a two-party barrier (so both
  reads precede either write: the skew is certain, not a race), then —
  seeing the other doctor on call — takes ITS OWN doctor off call and
  COMMITs. Disjoint write sets (one node each); both commit; the final
  state has nobody on call.

  The probe's contract is the checkers' (see `workload`): the history
  passes the snapshot-isolation family, FAILS [:serializable] with
  :G2-item, and at least one round must really have skewed — a run that
  never produced a skew proves nothing and is red.

  Elle sees every sub-transaction as its own txn over rw-registers (the
  doctor's `ver` tag, globally unique per write; a read of the initial
  tag 0 is the register's initial state, nil)."
  (:require [jepsen [checker :as checker]
                    [generator :as gen]
                    [history :as h]]
            [jepsen.relate [checker :as cc]
                               [client :as c]
                               [elle :as elle]
                               [workload :as w]])
  (:import (java.util.concurrent BrokenBarrierException CyclicBarrier
                                 TimeUnit TimeoutException)
           (org.neo4j.driver Record)))

(def ^:const barrier-timeout-secs
  "How long one transaction waits for its partner at the barrier."
  10)

(def ^:const create-pair
  "A fresh round's two doctors, both on call, version tag 0."
  "CREATE (:Doctor {round: $r, name: 'a', oncall: true, ver: 0}),
          (:Doctor {round: $r, name: 'b', oncall: true, ver: 0})")

(def ^:const read-pair
  "Both doctors in one statement, on the transaction's pinned snapshot."
  "MATCH (a:Doctor {round: $r, name: 'a'}), (b:Doctor {round: $r, name: 'b'})
   RETURN a.oncall AS ao, b.oncall AS bo, a.ver AS av, b.ver AS bv")

(def ^:const go-off-call
  "The transaction's one write: its own doctor off call, fresh tag.
  RETURN makes a lost write (zero matched rows) die loudly in
  single-record!."
  "MATCH (d:Doctor {round: $r, name: $me})
   SET d.oncall = false, d.ver = $nv
   RETURN d.name AS name")

(def ^:const count-on-call
  "The round's invariant, read after both transactions ended: doctors
  still on call (the invariant is >= 1)."
  "MATCH (d:Doctor {round: $r}) WHERE d.oncall RETURN count(d) AS n")

(def ^:const count-doctors
  "Setup verification: the store holds no doctors before round one."
  "MATCH (d:Doctor) RETURN count(d) AS n")

(defn- doctor-key
  "The Elle register key of round r's doctor on `side` (:a or :b)."
  [r side]
  (str "r" r (name side)))

(defn- side-txn!
  "One side's transaction of a round, as a map describing what it
  observed, whether it attempted its write and how it completed.
  A failure before the barrier resets it, so the partner is released
  instead of waiting out the timeout; a broken or timed-out barrier is
  a definitive client-side abort (nothing was written)."
  [client ^CyclicBarrier barrier r side nv]
  (let [state (volatile! {:observed nil :wrote? false})
        me (name side)
        completion
        (c/explicit-txn!
         client {}
         (fn [tx]
           (let [^Record rec (try (c/single-record! tx read-pair {"r" (long r)})
                                  (catch Throwable t (.reset barrier) (throw t)))
                 obs {:a-oncall (.asBoolean (.get rec "ao"))
                      :b-oncall (.asBoolean (.get rec "bo"))
                      :a-ver (.asLong (.get rec "av"))
                      :b-ver (.asLong (.get rec "bv"))}]
             (vswap! state assoc :observed obs)
             (if (try (.await barrier barrier-timeout-secs TimeUnit/SECONDS)
                      false
                      (catch BrokenBarrierException _ true)
                      (catch TimeoutException _ true))
               [:abort {:barrier-broken? true}]
               (if (get obs (if (= side :a) :b-oncall :a-oncall))
                 (do (vswap! state assoc :wrote? true)
                     (c/single-record! tx go-off-call
                                       {"r" (long r) "me" me "nv" (long nv)})
                     [:commit {}])
                 [:abort {:other-off-call? true}])))))]
    (merge {:side side :key (doctor-key r side) :write-ver nv}
           @state
           (select-keys completion [:type :error :error-class]))))

(defn- round!
  "One round: create the pair, run both sides concurrently behind the
  barrier, read the invariant. A failed setup is a :fail round (no
  transactions ran); the round's :error-class is the worst of its
  sides' (harness over connection) so client-hygiene sees it."
  [client _test op]
  (let [{:keys [round a-ver b-ver]} (:value op)
        driver ^org.neo4j.driver.Driver (:driver client)
        setup (try (with-open [s (.session driver)]
                     (.consume (.run s create-pair (c/bolt-params {"r" (long round)}))))
                   nil
                   (catch Throwable t t))]
    (if setup
      (let [[type class] (c/classify-error setup)]
        (assoc op :type :fail :error (.getMessage ^Throwable setup)
               :error-class class))
      (let [barrier (CyclicBarrier. 2)
            fa (future (side-txn! client barrier round :a a-ver))
            fb (future (side-txn! client barrier round :b b-ver))
            txns [@fa @fb]
            classes (set (keep :error-class txns))
            on-call (try (with-open [s (.session driver)]
                           (.asLong (.get ^Record (c/single-record!
                                                   s count-on-call
                                                   {"r" (long round)})
                                          "n")))
                         (catch Throwable _ nil))]
        (cond-> (assoc op :type :ok
                       :value {:round round :txns txns :on-call on-call})
          (classes :harness) (assoc :error-class :harness)
          (and (not (classes :harness)) (classes :connection))
          (assoc :error-class :connection))))))

(defn- round-gen
  "Infinite stream of rounds, each with a fresh round number and the two
  unique version tags its sides will write."
  []
  (let [ctr (atom 0)]
    (repeatedly
     (fn []
       (let [r (swap! ctr inc)]
         {:type :invoke :f :round
          :value {:round r :a-ver (* 2 r) :b-ver (inc (* 2 r))}})))))

(defn- ->elle-txn
  "One side's rw-register txn value. A txn that never observed (it died
  before its read returned) is reads-only with nil values; one that
  attempted its write carries the :w. Tag 0 is the initial state: nil."
  [{:keys [side observed wrote? write-ver] :as txn} r]
  (let [init (fn [v] (when-not (zero? v) v))
        ka (doctor-key r :a)
        kb (doctor-key r :b)]
    (cond-> [[:r ka (some-> observed :a-ver init)]
             [:r kb (some-> observed :b-ver init)]]
      wrote? (conj [:w (doctor-key r side) write-ver]))))

(defn ->elle-history
  "The probe history as an elle.rw-register history: every completed
  round yields TWO txn ops, invoked together and completed together
  (they overlap by construction), each on its own process. Rounds whose
  setup failed carry no transactions and are dropped."
  [history]
  (let [rounds (->> history
                    (h/filter (h/has-f? :round))
                    (filter #(and (= :ok (:type %)) (:txns (:value %)))))
        ops (reduce
             (fn [acc op]
               (let [{:keys [round txns]} (:value op)
                     t0 (* 10 (long round))
                     ps (map (fn [i] (+ (* 2 round) i)) [0 1])
                     invokes (map (fn [p txn i]
                                    {:type :invoke :f :txn :process p
                                     :time (+ t0 i)
                                     :value (mapv (fn [[f k v]]
                                                    (if (= f :r) [f k nil] [f k v]))
                                                  (->elle-txn txn round))})
                                  ps txns [0 1])
                     done (map (fn [p txn i]
                                 {:type (:type txn) :f :txn :process p
                                  :time (+ t0 2 i)
                                  :value (->elle-txn txn round)})
                               ps txns [0 1])]
                 (into acc (concat invokes done))))
             []
             rounds)]
    (h/history ops)))

(defn skewed?
  "True when the round's two sides both committed and the invariant is
  broken — nobody left on call."
  [{:keys [txns on-call]}]
  (and (every? #(= :ok (:type %)) txns) (= 0 on-call)))

(defn skew-observed
  "The probe's own verdict, independent of Elle: the lane is conclusive
  only when at least one round really skewed. Rounds where both
  committed but someone is still on call (or the invariant read was
  lost) are impossible-or-unreadable and fail the probe."
  []
  (reify checker/Checker
    (check [_this _test history _opts]
      (let [rounds (->> history
                        (h/filter (h/has-f? :round))
                        (filter #(and (= :ok (:type %)) (:txns (:value %))))
                        (mapv :value))
            both (filter (fn [{:keys [txns]}]
                           (every? #(= :ok (:type %)) txns))
                         rounds)
            skew (filter skewed? both)]
        {:valid? (boolean (and (seq skew) (= (count both) (count skew))))
         :rounds (count rounds)
         :both-committed (count both)
         :skewed (count skew)
         :conclusive? (boolean (seq skew))}))))

(defn checkers
  "The probe's checkers: the SI family GATES (write skew is allowed);
  [:serializable] is EXPECTED to fail with :G2-item; skew-observed makes
  an inconclusive run red."
  []
  (merge (elle/write-skew-checkers ->elle-history)
         {:skew-observed (skew-observed)}))

(defn workload
  "The write-skew probe lane. opts wants :time-limit, :nemesis-interval,
  :op-rate, :fault-cycle (nil unless faults were requested)."
  [{:keys [fault-cycle] :as opts}]
  {:name (str "relate-write-skew" (when fault-cycle "-kill9"))
   :client-handlers {:round round!}
   :setup (fn setup [uri user password]
            (c/workload-setup!
             uri user password
             {:statements []
              :verify [count-doctors {"n" 0}]}))
   :test-opts {}
   :generator (w/lane-phases (->> (round-gen)
                                 (gen/stagger (/ 1.0 (:op-rate opts))))
                            opts)
   :checker (checker/compose
             (cond-> (assoc (checkers)
                            :stats (checker/stats)
                            :client-hygiene (cc/client-hygiene (boolean fault-cycle)))
               fault-cycle (assoc :fault-evidence (cc/fault-evidence {:cycle fault-cycle}))))})
