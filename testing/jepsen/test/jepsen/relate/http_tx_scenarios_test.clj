(ns jepsen.relate.http-tx-scenarios-test
  "The HTTP tx scenarios' argument parse and refused-begin handling, on
  stubbed answers (no server): a bad idle-timeout argument is refused by
  name at the parse, and a refused begin ends its scenario with one FAIL
  line instead of cascading."
  (:require [clojure.string :as str]
            [clojure.test :refer [deftest is testing]]
            [jepsen.relate.http-client :as hc]
            [jepsen.relate.http-tx-scenarios :as scenarios]))

(deftest idle-timeout-parses-a-positive-integer
  (is (= 2 (#'scenarios/parse-idle-secs "2")))
  (is (= 60 (#'scenarios/parse-idle-secs "60"))))

(deftest a-bad-idle-timeout-is-named-at-the-parse
  (doseq [bad ["two" "" "0" "-3" "1.5" "2s"]]
    (testing (pr-str bad)
      (let [e (try (#'scenarios/parse-idle-secs bad) nil
                   (catch clojure.lang.ExceptionInfo e e))]
        (is (some? e))
        (is (str/includes? (ex-message e) "idle-timeout-secs"))
        (is (str/includes? (ex-message e) (pr-str bad)))
        (is (= {:argument "idle-timeout-secs" :value bad} (ex-data e)))))))

(deftest a-refused-begin-ends-the-scenario-with-one-fail-line
  (doseq [[label _ _ :as row] @#'scenarios/scenario-table]
    (testing label
      (let [calls    (atom 0)
            failures (atom [])
            out      (with-out-str
                       (with-redefs [hc/send* (fn [& _]
                                                (swap! calls inc)
                                                {:status 400
                                                 :body {:errors [{:code "42001" :message "bad"}]}})]
                         (#'scenarios/run-scenario! {} failures {:stamp "s0" :idle-secs 1} row)))]
        (is (= 1 @calls) "no request after the refused begin")
        (is (= [(str label ": begin answers 201 with a transaction id")] @failures))
        (is (= 1 (count (re-seq #"FAIL" out))) out)))))
