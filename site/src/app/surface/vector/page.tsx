import type { Metadata } from "next";

import { RedirectStub } from "@/components/redirect-stub";
import { capabilityAnchor } from "@/data/capabilities";

export const metadata: Metadata = {
  title: "Moved to Capabilities",
  description:
    "This surface now lives in the Capabilities gallery under Search & GenAI.",
};

export default function vectorRedirectPage() {
  return (
    <RedirectStub to={capabilityAnchor("search-genai")} label="Capabilities · Search & GenAI" />
  );
}
