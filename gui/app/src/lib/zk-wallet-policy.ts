// Experimental, unaudited holder policy for a single ordered attribute.
// Use one instance across all requesters for that subject and attribute.
// Bounds are inclusive integer units (e.g. UTC calendar day numbers).
export function thresholdBudget(first: number, last: number, minimum: number) {
  if (![first, last, minimum, last - first + 1].every(Number.isSafeInteger)
    || minimum < 2 || last - first + 1 < minimum) {
    throw new RangeError("Expected a safe integer interval containing at least the minimum candidates.");
  }

  return {
    /** Private wallet state. Persist locally if disclosures span sessions. */
    snapshot: () => ({ first, last, minimum }),

    /**
     * Pass to HolderRequest.present only for a wallet-recognized plain ASK
     * meaning attribute <= cutoff. The evidence alone cannot bind that meaning.
     * Compose with the user's consent. Call this gate last, at release time.
     */
    atMost(cutoff: number) {
      return (evidence: string): boolean => {
        if (!Number.isSafeInteger(cutoff)) return false;
        // Test both reachable partitions before consulting the answer. Refusing
        // only the smaller side would itself disclose which side was true.
        if (first <= cutoff && cutoff < last
          && (cutoff - first + 1 < minimum || last - cutoff < minimum)) return false;

        let value;
        try {
          value = JSON.parse(evidence);
        } catch {
          return false;
        }
        if (typeof value?.answer !== "boolean" || Object.keys(value).length !== 1) return false;
        // Re-read the shared bounds on each callback, even for pending requests.
        // Charge synchronously before release, including if delivery later fails.
        if (value.answer) {
          if (cutoff < first) return false;
          last = Math.min(last, cutoff);
        } else {
          if (cutoff >= last) return false;
          first = Math.max(first, cutoff + 1);
        }
        return true;
      };
    },
  };
}
