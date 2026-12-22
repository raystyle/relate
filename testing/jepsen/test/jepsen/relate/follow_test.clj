(ns jepsen.relate.follow-test
  "The follower lane's checker verdicts (ADR-1008) on synthetic histories
  in the op shape the client produces."
  (:require [clojure.test :refer [deftest is testing]]
            [jepsen [checker :as checker]]
            [jepsen.relate [follow :as f]]))

(defn- read-op [i k ids]
  {:index i :type :ok :f :follow-read :process (+ 3 k)
   :value {:follower k :ids (set ids)}})

(defn- final [i ids] {:index i :type :ok :f :read :process 0 :value {:ids (set ids)}})

(defn- conv [i k ok? ids w]
  {:index i :type :ok :f :converge :process 0
   :value {:follower k :converged? ok? :count (count ids) :writer-count (count w)}})

(defn- check [c history] (checker/check c {} history {}))

(deftest monotonic-reads
  (testing "a view that only grows passes"
    (is (:valid? (check (f/monotonic-reads)
                        [(read-op 0 0 [1]) (read-op 1 0 [1 2]) (read-op 2 1 [1])]))))
  (testing "an id that vanishes from the same follower is a violation"
    (let [r (check (f/monotonic-reads) [(read-op 0 0 [1 2]) (read-op 1 0 [1])])]
      (is (false? (:valid? r)))
      (is (= [2] (-> r :violations first :vanished)))))
  (testing "two followers are independent"
    (is (:valid? (check (f/monotonic-reads) [(read-op 0 0 [1 2]) (read-op 1 1 [1])])))))

(deftest no-phantoms
  (is (:valid? (check (f/no-phantoms) [(read-op 0 0 [1 2]) (final 1 [1 2 3])])))
  (let [r (check (f/no-phantoms) [(read-op 0 0 [1 2 9]) (final 1 [1 2])])]
    (is (false? (:valid? r)))
    (is (= [9] (:phantoms r))))
  (is (false? (:valid? (check (f/no-phantoms) [(read-op 0 0 [1])])))
      "no final read is red, never vacuously green"))

(deftest convergence
  (is (:valid? (check (f/convergence 2) [(conv 0 0 true [1] [1]) (conv 1 1 true [1] [1])])))
  (is (false? (:valid? (check (f/convergence 2) [(conv 0 0 true [1] [1]) (conv 1 1 false [] [1])]))))
  (is (false? (:valid? (check (f/convergence 2) [(conv 0 0 true [1] [1])])))
      "a follower with no converge result is red"))

(deftest the-pin-on-the-known-defect
  (let [bad  [(read-op 0 0 [1 2]) (read-op 1 0 [1]) (final 2 [1])]
        good [(read-op 0 0 [1]) (read-op 1 0 [1 2]) (final 2 [1 2])]
        inner {:monotonic (f/monotonic-reads) :no-phantoms (f/no-phantoms)}]
    (testing "pinned: a violation is the expected outcome"
      (let [r (check (f/expected-failure true inner) bad)]
        (is (true? (:valid? r)))
        (is (= "REL8-4098" (:expected-failure r)))))
    (testing "pinned: a clean history means the defect is gone — red, remove the pin"
      (is (false? (:valid? (check (f/expected-failure true inner) good)))))
    (testing "unpinned: a violation fails the run, a clean history passes"
      (is (false? (:valid? (check (f/expected-failure false inner) bad))))
      (is (true? (:valid? (check (f/expected-failure false inner) good)))))))
