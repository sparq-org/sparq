import credentialsV2 from "./credentials-v2.json" with { type: "json" };
import credentialsV1 from "./credentials-v1.json" with { type: "json" };
import integrityV2 from "./data-integrity-v2.json" with { type: "json" };
import integrityV1 from "./data-integrity-v1.json" with { type: "json" };
import multikey from "./multikey-v1.json" with { type: "json" };
import did from "./did-v1.json" with { type: "json" };

export const contexts = new Map<string, object>([
  ["https://www.w3.org/ns/credentials/v2", credentialsV2["@context"]],
  ["https://www.w3.org/2018/credentials/v1", credentialsV1["@context"]],
  ["https://w3id.org/security/data-integrity/v2", integrityV2["@context"]],
  ["https://w3id.org/security/data-integrity/v1", integrityV1["@context"]],
  ["https://w3id.org/security/multikey/v1", multikey["@context"]],
  ["https://www.w3.org/ns/did/v1", did["@context"]],
]);
