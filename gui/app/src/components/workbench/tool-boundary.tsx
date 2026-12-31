"use client";

// Keeps a fault in one tool inside its tab. Without a boundary React unmounts the whole workbench
// when a panel throws while it renders, or when its code cannot be downloaded.

import * as React from "react";
import { RotateCcw } from "lucide-react";

import { Button } from "@/components/ui/button";
import { recordAppError } from "@/lib/app-errors";

interface Fault {
  /** Its code did not arrive, as after a lost connection or an update of the site. */
  download: boolean;
  message: string;
}

export class ToolBoundary extends React.Component<
  { children: React.ReactNode },
  { fault: Fault | null }
> {
  state: { fault: Fault | null } = { fault: null };

  static getDerivedStateFromError(error: unknown): { fault: Fault } {
    const { name, message } = error instanceof Error ? error : new Error(String(error));
    return { fault: { download: name === "ChunkLoadError", message } };
  }

  componentDidCatch(error: unknown) {
    recordAppError("app", error);
  }

  render() {
    const { fault } = this.state;
    if (!fault) return this.props.children;
    return (
      <div
        role="alert"
        data-tool-fault
        className="mx-auto flex h-full max-w-prose flex-col items-start justify-center gap-3 p-8 text-sm"
      >
        <p className="font-medium">
          {fault.download ? "This tool could not be downloaded." : "This tool has stopped."}
        </p>
        <p className="text-muted-foreground">
          {fault.download
            ? "Check the connection and try again. If that does not help, reload the page. "
            : "What you entered in it may be lost. "}
          The other tools and the data of the workspace are not affected.
        </p>
        <pre className="max-h-40 w-full overflow-auto whitespace-pre-wrap rounded-md border bg-muted/30 p-2 font-mono text-xs [overflow-wrap:anywhere]">
          {fault.message}
        </pre>
        <Button size="sm" variant="outline" onClick={() => this.setState({ fault: null })}>
          <RotateCcw /> {fault.download ? "Try again" : "Open it again"}
        </Button>
      </div>
    );
  }
}
