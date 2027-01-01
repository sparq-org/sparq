// Cargo captures successful Node stdout. Append both test invocations to
// one runner-local file, keeping the normal spec reporter for failures.
import { appendFileSync } from 'node:fs';

export default async function* timings(events) {
  for await (const { type, data } of events) {
    if (type !== 'test:pass' && type !== 'test:fail') continue;
    appendFileSync(process.env.SPARQ_QUERY_TIMINGS,
      JSON.stringify({ type, file: data.file, name: data.name, ms: data.details.duration_ms }) + '\n');
  }
}
