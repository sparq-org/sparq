import type { Metadata, Viewport } from "next";
import { Inter } from "next/font/google";
import { Toaster } from "sonner";

import "./globals.css";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { AppShell } from "@/components/layout/app-shell";
import { withBasePath } from "@/lib/base-path";
import { retireServiceWorkersScript } from "@/lib/retired-service-workers";

const inter = Inter({
  subsets: ["latin"],
  variable: "--font-inter",
  display: "swap",
});

export const metadata: Metadata = {
  title: {
    default: "sparq — a SOTA RDF + SPARQL engine, live in your tab",
    template: "%s · sparq",
  },
  description:
    "sparq is a state-of-the-art Rust RDF + SPARQL engine with a browser WASM port. This showcase runs real sparq — SPARQL, SHACL, reasoning, Solid — live in your tab, honestly labelled where it cannot.",
  // [OPUS-4.8] sq-9vw5 — basePath-switched so the favicon resolves under both the Pages
  // `/sparq` prefix AND the Tauri root-relative build (a hardcoded `/sparq/…` is NOT
  // rewritten by Next, so it must read the env-derived base path).
  icons: { icon: withBasePath("/logo.svg") },
};

export const viewport: Viewport = {
  themeColor: [
    { media: "(prefers-color-scheme: light)", color: "#f7fbfc" },
    { media: "(prefers-color-scheme: dark)", color: "#13181c" },
  ],
};

export default function RootLayout({
  children,
}: Readonly<{ children: React.ReactNode }>) {
  return (
    <html lang="en" suppressHydrationWarning>
      <head>
        {/* Keep an inline script in <head>. Without one, Chrome holds the first paint back until
            the preloaded font is there; with one, the text shows at once in the fallback font,
            whose size next/font adjusts to Inter's. */}
        <script dangerouslySetInnerHTML={{ __html: retireServiceWorkersScript() }} />
      </head>
      <body className={`${inter.variable} font-sans antialiased`}>
        {/* [OPUS-4.8] sq-vw3ax — DARK-FIRST default (the approved bold redesign direction).
            Was `defaultTheme="system"` + `enableSystem`; the lead is now genuinely dark to
            match the mockups (proposals/web-{home,try,capabilities}.html lead in .dark).
            `enableSystem` is turned OFF so a no-preference visitor gets the dark lead rather
            than their OS scheme; the ThemeToggle still flips to light and persists the
            choice (next-themes localStorage), so the light toggle keeps working. This is
            SAFE for un-redesigned routes: every page already renders coherently under the
            complete `.dark` OKLCH palette in globals.css. The atmospheric .bg-atmos/.bg-grid
            utilities are OPT-IN per page, so this flip changes only the default colour
            scheme, never any page's structure. */}
        <ThemeProvider
          attribute="class"
          defaultTheme="dark"
          enableSystem={false}
          disableTransitionOnChange
        >
          <TooltipProvider>
            <AppShell>{children}</AppShell>
          </TooltipProvider>
          <Toaster richColors position="bottom-right" />
        </ThemeProvider>
      </body>
    </html>
  );
}
