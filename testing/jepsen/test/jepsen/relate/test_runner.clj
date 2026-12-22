(ns jepsen.relate.test-runner
  "The suite runner (clojure -M:test): runs every namespace in
  `test-namespaces` and exits 0 only when every test passes — the lane
  matrix's gate. A new suite registers here and nowhere else."
  (:require [clojure.test :refer [run-tests]]))

(def ^:private test-namespaces
  '[jepsen.relate.checker-test
    jepsen.relate.compare-test
    jepsen.relate.follow-test
    jepsen.relate.http-tx-client-test
    jepsen.relate.http-tx-scenarios-test
    jepsen.relate.write-skew-test])

(defn -main
  [& _]
  (apply require test-namespaces)
  (let [{:keys [fail error]} (apply run-tests test-namespaces)]
    (System/exit (if (zero? (+ fail error)) 0 1))))
