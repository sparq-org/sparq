import type { Metadata } from "next";

import { RedirectStub } from "@/components/redirect-stub";
import { capabilityAnchor } from "@/data/capabilities";

export const metadata: Metadata = {
  title: "Moved to Capabilities",
  description:
    "This surface now lives in the Capabilities gallery under Query & data.",
};

export default function geosparqlRedirectPage() {
  return (
    <RedirectStub to={capabilityAnchor("query-data")} label="Capabilities · Query & data" />
  );
}
