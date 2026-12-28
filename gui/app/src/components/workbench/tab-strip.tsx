"use client";

// [OPUS-4.8] sq-ixc3.9 — the IDE-style TAB STRIP (research/gui-design.md §A.2). Each open tool
// is a tab; the active tab's panel fills the full-bleed work area below. The last tab is not
// closable (the work area never empties).

import * as React from "react";
import { X } from "lucide-react";
import { onTablistKeyDown, rovingTabIndex } from "@sparq/client";

import { cn } from "@/lib/utils";
import { toolById, TIER_META } from "@/data/tools";
import type { OpenTab } from "@/components/workbench/workbench";

interface TabStripProps {
  tabs: OpenTab[];
  activeId: string;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
}

/** The DOM id of a tool's tab, which also labels that tool's panel. */
export function tabElementId(toolId: string): string {
  return `workbench-tab-${toolId}`;
}

/** Move the focus to the selected tab, for when the element that should have it is gone. */
export function focusSelectedTab(): void {
  document
    .querySelector<HTMLElement>('[data-open-tools] [role="tab"][aria-selected="true"]')
    ?.focus();
}

export function TabStrip({ tabs, activeId, onSelect, onClose }: TabStripProps) {
  // Closing the focused tab removes it, so the focus moves to the tab that takes its place.
  const stripRef = React.useRef<HTMLDivElement>(null);
  const refocusRef = React.useRef(false);
  React.useEffect(() => {
    if (!refocusRef.current) return;
    const selected = stripRef.current?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!selected) return; // the next render selects one
    refocusRef.current = false;
    selected.focus();
  }, [tabs, activeId]);
  const close = (toolId: string) => {
    refocusRef.current = true;
    onClose(toolId);
  };

  return (
    // [OPUS-4.8] sq-vw3ax (#820 redesign) — IDE tab strip with a subtle card gradient + a
    // teal-glow underline on the active tab (the proposal's accent-lit spine).
    <div
      ref={stripRef}
      role="tablist"
      aria-label="Open tools"
      data-open-tools
      onKeyDown={onTablistKeyDown}
      className="flex h-9 shrink-0 items-stretch overflow-x-auto border-b bg-gradient-to-b from-card to-[color-mix(in_oklch,var(--card)_70%,var(--background))]"
    >
      {tabs.map((tab) => {
        const tool = toolById(tab.id);
        const tier = tool ? TIER_META[tool.tier] : null;
        const isActive = tab.id === activeId;
        const Icon = tool?.icon;
        const closable = tabs.length > 1;
        return (
          <div
            key={tab.id}
            role="presentation"
            className={cn(
              "group relative flex items-stretch border-r text-xs",
              isActive
                ? "bg-background font-medium text-foreground after:absolute after:inset-x-2.5 after:-bottom-px after:h-0.5 after:rounded-full after:bg-gradient-to-r after:from-primary after:to-transparent after:shadow-[0_0_8px_var(--primary)]"
                : "text-muted-foreground hover:bg-accent/40",
            )}
          >
            <button
              type="button"
              role="tab"
              id={tabElementId(tab.id)}
              aria-selected={isActive}
              aria-keyshortcuts={closable ? "Delete" : undefined}
              tabIndex={rovingTabIndex(isActive)}
              className={cn(
                "flex cursor-pointer items-center gap-1.5 px-3 outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                closable && "pr-8",
              )}
              onClick={() => onSelect(tab.id)}
              onKeyDown={(e) => {
                if (e.key === "Delete" && closable) close(tab.id);
              }}
            >
              {Icon ? <Icon className="size-3.5" aria-hidden /> : null}
              <span>{tab.label}</span>
              {tier ? (
                <span className={cn("size-1.5 rounded-full", tier.dot)} aria-hidden />
              ) : null}
            </button>
            {closable ? (
              // For the pointer only: a tablist may contain nothing but tabs. The Delete key and
              // the command palette close a tab too.
              <button
                type="button"
                tabIndex={-1}
                aria-hidden
                title={`Close ${tab.label}`}
                data-close-tab={tab.id}
                className="absolute right-3 top-1/2 -translate-y-1/2 rounded p-0.5 opacity-0 hover:bg-accent group-hover:opacity-100"
                onClick={() => close(tab.id)}
              >
                <X className="size-3" />
              </button>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}
