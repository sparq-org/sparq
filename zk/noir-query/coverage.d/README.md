Expression coverage fragments

Each lane fragment is a JSON object with feature, function and case arrays using the
central manifest schema. Entries replace matching central rows by identifier.
Isolated function and feature controls retain the central corpus references. Passing
cases run through the shared engine, interpreter and generated-circuit runner; a
fragment cannot establish coverage through host evaluation alone.

A fragment may also supply a `fixtures` array of full corpus cases with unique
identifiers. Register their statuses in the central manifest. The Rust coverage
runner and the Node compiler agreement check read the same fixtures and reject
duplicate identifiers. The `probes` field on expression fixtures lists the
original probe names exercised by each query.
