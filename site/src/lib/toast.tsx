"use client";

// Import `toast` from here, never from "sonner" (ESLint refuses that): the import also puts the place
// where messages appear on the page (src/components/toaster.tsx).
import { Toaster, toast } from "sonner";

import { provideToaster } from "@/components/toaster";

if (typeof window !== "undefined") {
  provideToaster(<Toaster richColors position="bottom-right" />);
}

export { toast };
