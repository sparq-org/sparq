import type { Metadata } from "next";

// The demo that lived here is archived with the circuits that it ran:
// https://github.com/sparq-org/sparq-zk-compose-archive. Old links land on the privacy surfaces.
import { RedirectStub } from "@/components/redirect-stub";
import { capabilityAnchor } from "@/data/capabilities";

export const metadata: Metadata = {
  title: "Moved to Capabilities",
  description:
    "This demo is archived. Zero-knowledge query proofs are in the Capabilities gallery under Privacy (ZK / MPC).",
};

export default function zkCarHireRedirectPage() {
  return (
    <RedirectStub to={capabilityAnchor("privacy")} label="Capabilities · Privacy (ZK / MPC)" />
  );
}
