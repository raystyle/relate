(ns jepsen.relate.http-tx-client-test
  "The HTTP tx-mode op classification (REL8-3451), pinned on stubbed
  answers: the ack boundary is the consumed 200 of the commit; a refused
  begin or commit is a definitive :fail; a transport failure anywhere is
  :info."
  (:require [clojure.test :refer [deftest is testing]]
            [jepsen.relate.http-client :as hc]))

(def ^:private op {:type :invoke :f :add :value 1})

(defn- invoke-with
  "invoke-tx! with `answers` — a fn (method path) -> response map or
  throwable to throw — standing in for the wire."
  [answers]
  (with-redefs [hc/send* (fn [_conn method path _body]
                           (let [r (answers method path)]
                             (if (instance? Throwable r) (throw r) r)))]
    (hc/invoke-tx! {} op "CREATE (:T)" nil)))

(def ^:private begun {:status 201 :body {:transaction {:id "tx-1"}}})

(deftest commit-200-is-the-ack
  (is (= :ok (:type (invoke-with
                     (fn [_ path]
                       (if (= path hc/tx-path) begun {:status 200 :body {}})))))))

(deftest a-refused-begin-is-a-definitive-fail
  (let [r (invoke-with (fn [_ _] {:status 400 :body {:errors [{:code "42001" :message "bad"}]}}))]
    (is (= :fail (:type r)))
    (is (re-find #"HTTP 400" (:error r)))))

(deftest a-201-without-an-id-is-a-fail-not-an-ack
  (is (= :fail (:type (invoke-with (fn [_ _] {:status 201 :body {}}))))))

(deftest a-refused-commit-is-a-definitive-fail
  (testing "a lost or expired id, a conflict — nothing committed"
    (doseq [status [404 409 500]]
      (let [r (invoke-with (fn [_ path]
                             (if (= path hc/tx-path)
                               begun
                               {:status status
                                :body {:errors [{:code "42000" :message "x"}]}})))]
        (is (= :fail (:type r)) (str status))))))

(deftest a-transport-failure-is-info
  (testing "during begin"
    (is (= :info (:type (invoke-with (fn [_ _] (java.io.IOException. "reset")))))))
  (testing "during commit — the commit may have landed"
    (is (= :info (:type (invoke-with
                         (fn [_ path]
                           (if (= path hc/tx-path)
                             begun
                             (java.io.IOException. "reset")))))))))
