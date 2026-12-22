(ns jepsen.relate.write-skew-test
  "The write-skew probe's checker verdicts, on synthetic round histories
  in the exact op shape the client produces:

  - a skewed round (both sides read the initial pair, each writes its
    own doctor, both commit, nobody on call): the SI family passes,
    [:serializable] fails with :G2-item (so the expect-anomaly wrapper
    is green), and skew-observed is conclusive
  - a serialized round (the second side reads the first's write and
    stands down): passes every model, so the expectation is RED — the
    probe cannot be satisfied by a history that has no skew
  - a lone-skew-free run is inconclusive and red"
  (:require [clojure.test :refer [deftest is testing]]
            [elle.rw-register]
            [jepsen [checker :as checker]
                    [history :as h]]
            [jepsen.relate [elle :as elle]
                               [write-skew :as ws]]))

(defn- side
  "One side's completion record."
  [side r type obs wrote? ver]
  {:side side :key (str "r" r (name side)) :type type
   :observed obs :wrote? wrote? :write-ver ver})

(def ^:private initial {:a-oncall true :b-oncall true :a-ver 0 :b-ver 0})

(defn- round-op
  "A completed :round op (the invoke is irrelevant to the derivation)."
  [index r txns on-call]
  {:index index :type :ok :f :round :process 0 :time (* 100 r)
   :value {:round r :txns txns :on-call on-call}})

(defn- skewed-round
  [r]
  (round-op (* 2 r) r
            [(side :a r :ok initial true (* 2 r))
             (side :b r :ok initial true (inc (* 2 r)))]
            0))

(defn- serialized-round
  "b started after a committed: it sees a's write and stands down."
  [r]
  (round-op (* 2 r) r
            [(side :a r :ok initial true (* 2 r))
             (side :b r :fail {:a-oncall false :b-oncall true
                               :a-ver (* 2 r) :b-ver 0}
                   false (inc (* 2 r)))]
            1))

(defn- check [chk ops]
  (checker/check chk {:name "unit"} (h/history ops) {}))

(deftest skewed-history-is-si-valid-and-not-serializable
  (let [ops [(skewed-round 1) (skewed-round 2)]
        cs (ws/checkers)]
    (testing "the SI family admits write skew"
      (is (true? (:valid? (check (:elle-si cs) ops)))))
    (testing "the serializable model rejects it with G2-item"
      (let [res (check (:elle-not-serializable cs) ops)]
        (is (true? (:valid? res)))
        (is (false? (:expected-verdict res)))
        (is (some #{:G2-item} (:anomaly-types res)))))
    (testing "the probe observed the skew"
      (let [res (check (:skew-observed cs) ops)]
        (is (true? (:valid? res)))
        (is (= 2 (:skewed res)))))))

(deftest serialized-history-fails-the-probe
  (let [ops [(serialized-round 1) (serialized-round 2)]
        cs (ws/checkers)]
    (is (true? (:valid? (check (:elle-si cs) ops))))
    (testing "no anomaly under serializable: the expectation is red"
      (let [res (check (:elle-not-serializable cs) ops)]
        (is (false? (:valid? res)))
        (is (true? (:expected-verdict res)))))
    (testing "no skew observed: inconclusive is a failure"
      (let [res (check (:skew-observed cs) ops)]
        (is (false? (:valid? res)))
        (is (false? (:conclusive? res)))))))

(deftest serializable-history-passes-both-models
  (let [ops [(serialized-round 1)]
        chk (elle/model-check elle.rw-register/check elle/serializable-models
                              ws/->elle-history)]
    (is (true? (:valid? (check chk ops))))
    (is (true? (:valid? (check (elle/model-check elle.rw-register/check
                                                 elle/si-models
                                                 ws/->elle-history)
                               ops))))))

(deftest a-round-that-lost-its-invariant-read-is-red
  (let [r 1
        op (round-op 2 r
                     [(side :a r :ok initial true 2)
                      (side :b r :ok initial true 3)]
                     nil)]
    (is (false? (:valid? (check (:skew-observed (ws/checkers)) [op]))))))
