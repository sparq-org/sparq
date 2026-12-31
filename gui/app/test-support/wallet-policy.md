# Repeated wallet disclosures

Experimental and unaudited. See #8452. The demo does not enable this policy by default.

For one subject and one date attribute, convert the prior and cutoffs to
inclusive UTC day numbers. For example, use 1 through 31 when the month is
already public and only the day remains unknown. Share the budget across
verifiers, credentials for the same fact and equivalent questions.

```ts
const birthDay = thresholdBudget(1, 31, 7);
// For a recognized ASK meaning "day of birth <= 21"
const withinBudget = birthDay.atMost(21);
const consent = (json: string) => userApproved && withinBudget(json);
```

Pass consent as the final argument to HolderRequest.present. The wallet must
recognize the exact request and its semantics locally before using this
callback. Evidence contains the answer alone for a plain ASK. Reject other
questions outside this path. A missing date or a different comparison can
change what a false answer means.

An interval suffices because each answer intersects the prior with a prefix
or suffix. Repeating an implied answer leaves the interval unchanged. If
either possible answer would leave too few days, decline both. This counts
candidate days only. It cannot account for outside information, correlations,
or unequal likelihoods.

The budget is in memory. To span sessions, serialize access, restore the
three snapshot fields in constructor order and durably save the updated
private snapshot before sending. Keep it local. A lost or stale snapshot
loses disclosure history. Do not restart with a wider prior.

## Public exchange checks

The GUI test repeats a sample ASK with one synthetic credential. The helper
checks shared context, types, method, domain, mode and boolean result, and
expects distinct request digests, challenges, input commitments and opaque
proof values. It covers this hidden-signature profile only. Field equality
checks cannot establish unlinkability or assess timing, lengths, network
metadata or patterns inside proof bytes.
