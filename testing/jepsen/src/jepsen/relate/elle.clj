(ns jepsen.relate.elle
  "The curated Elle anomaly set (LABS-652) as jepsen checkers.

  The whitelist mechanism is the consistency-model vector itself (elle
  has no :skip-checks option): elle's checkers default to
  [:strict-serializable], which proscribes G2/write skew — but SI
  permits G2, and Relate's ADRs deliberately ship SI (ADR-0015
  Alternatives: 'SSI / read-set validation — Rejected'; reaffirmed
  ADR-0028: 'SSI / write-skew detection is out of scope'). Checking the
  snapshot-isolation model family IS the whitelist: PL-SI proscribes
  [:internal :G1 :G-SI :G-nonadjacent :PL-SI-cycle-exists] and, via
  implied models, :lost-update and :G0 — but not :G2 or :G2-item.
  Strong-session-snapshot-isolation is asserted because one Bolt
  connection = one session and per-connection transactions are strictly
  ordered (ADR-0028).

  The counter and bank workloads read everything they write (read set ⊆
  write set), so any two concurrent transactions sharing a key have
  overlapping write sets and first-committer-wins (ADR-0015 §4) aborts
  one — no rw anti-dependency edge between committed transactions, no
  G2 cycle constructible, the SI history serializes in commit order.
  That is why those lanes additionally GATE on [:serializable]: the
  same history must pass it. [:strict-serializable] is discovery only —
  realtime plausibly holds (ack-after-apply_redo, snapshot pinned at
  BEGIN), but no ADR states it as a claim, so its verdict is recorded
  and never fails the run.

  The write-skew probe (jepsen.relate.write-skew) shows the same engine
  admits G2 when the read set is larger than the write set: it passes
  the SI models and is expected to FAIL [:serializable] with :G2-item."
  (:require [elle [list-append :as list-append]
                    [rw-register :as rw-register]]
            [jepsen [checker :as checker]]))

(def si-models
  "The whitelist vector: raw SI plus its strong-session strengthening."
  [:snapshot-isolation :strong-session-snapshot-isolation])

(def serializable-models
  "The [:serializable] model vector: the counter/bank gate (SI ≡
  serializable by workload shape) and the write-skew probe's expected
  failure."
  [:serializable])

(def strict-serializable-models
  "Discovery only — never a gate."
  [:strict-serializable])

(defn model-check
  "Wraps an elle check fn (elle.list-append/check or
  elle.rw-register/check) and a consistency-model vector into a jepsen
  checker. `history-xform` reshapes the jepsen history into the op shape
  the elle namespace consumes — identity when the history's client ops
  already carry mop-vector :values, a derivation when the lane's ops are
  workload-shaped (the bank lane's :transfer maps).

  elle's error objects (duplicate appends, unexpected mop types) throw
  out of the check; jepsen's compose wraps every checker in check-safe,
  so a thrown client-discipline bug surfaces as :valid? :unknown — a
  red run — instead of a quiet pass."
  [check-fn models history-xform]
  (reify checker/Checker
    (check [_this _test history _opts]
      (assoc (check-fn {:consistency-models models} (history-xform history))
             :consistency-models models))))

(defn- reframe
  "Rewraps a checker: runs it and merges `(verdict-of res)` over its
  result. The one spelling of 'record the real verdict, then state the
  verdict the run is gated on' that discovery-only and expect-anomaly
  both are."
  [chk verdict-of]
  (reify checker/Checker
    (check [_this test history opts]
      (let [res (checker/check chk test history opts)]
        (merge res (verdict-of res))))))

(defn discovery-only
  "Rewraps a checker so its verdict is RECORDED but never fails the run:
  the [:strict-serializable] lane is discovery, not a gate. The real
  verdict rides :discovery-verdict; :valid? is forced true so compose
  propagates the gate verdicts alone."
  [chk]
  (reframe chk (fn [res] {:discovery-only? true
                          :discovery-verdict (:valid? res)
                          :valid? true})))

(defn expect-anomaly
  "Rewraps a checker whose verdict is EXPECTED to be invalid with
  `anomaly` among its :anomaly-types: :valid? is true only then. A
  history that unexpectedly satisfies the model, or fails it with other
  anomalies alone, is red. The real verdict rides :expected-verdict."
  [chk anomaly]
  (reframe chk (fn [res] {:expected-anomaly anomaly
                          :expected-verdict (:valid? res)
                          :valid? (boolean (and (false? (:valid? res))
                                                (some #{anomaly} (:anomaly-types res))))})))

(defn- lane-checkers
  "The elle checker triple every Elle lane runs over its own check fn
  and history transform: the SI whitelist gate, the [:serializable]
  workload-shape gate, and [:strict-serializable] as discovery only."
  [check-fn history-xform]
  {:elle-si
   (model-check check-fn si-models history-xform)

   :elle-serializable
   (model-check check-fn serializable-models history-xform)

   :elle-strict-serializable
   (discovery-only
     (model-check check-fn strict-serializable-models history-xform))})

(defn counter-checkers
  "The elle checker triple for the counter lane: list-append is the
  primary namespace (most powerful rules — version order inferred from
  unique appends), the history is consumed as-is (its ops are already
  mop-vector txns)."
  []
  (lane-checkers list-append/check identity))

(defn bank-checkers
  "The elle checker triple for the bank lane, over rw-registers (there
  is no elle.bank namespace — bank conservation and non-negativity are
  jepsen's own bank checker, wired in the bank workload)."
  [history-xform]
  (lane-checkers rw-register/check history-xform))

(defn write-skew-checkers
  "The write-skew probe's pair over elle.rw-register, derived from the
  lane triple: the SI family GATES (write skew is allowed), and the
  [:serializable] row must FAIL with :G2-item (an anomaly the SI models
  do not proscribe). The discovery row is not part of the probe."
  [history-xform]
  (let [lane (lane-checkers rw-register/check history-xform)]
    {:elle-si (:elle-si lane)
     :elle-not-serializable (expect-anomaly (:elle-serializable lane)
                                            :G2-item)}))
