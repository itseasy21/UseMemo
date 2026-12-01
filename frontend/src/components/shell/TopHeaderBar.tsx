"use client";

import { useEffect, useState } from "react";
import Link from "next/link";
import { Menu, Mic, PanelRightClose, PanelRightOpen, Search, SunMoon } from "lucide-react";

import { BrandMark } from "@/components/ui/Brand";
import { useMobileHostPlatform } from "@/hooks/use-mobile-host";
import { Button } from "@/components/ui/Button";
import { Kbd } from "@/components/ui/Kbd";
import { BRAND } from "@/generated/brand";
import type { Meeting } from "@/lib/demo-data";
import { hasMacOverlayTrafficLights, modKeyPrefix } from "@/lib/platform";
import { cn } from "@/lib/utils";
import { useWorkspaceStore } from "@/stores/workspace";

export function TopHeaderBar({
  drawerId,
  showRightToggle = true,
}: {
  meeting?: Meeting;
  drawerId?: string;
  showRightToggle?: boolean;
}) {
  const [modKey, setModKey] = useState("⌘");
  const [macOverlay, setMacOverlay] = useState(false);
  const mobileHost = useMobileHostPlatform();

  const mobileNavOpen = useWorkspaceStore((state) => state.mobileNavOpen);
  const openMobileNav = useWorkspaceStore((state) => state.openMobileNav);
  const openPalette = useWorkspaceStore((state) => state.openPalette);
  const openNewRecording = useWorkspaceStore((state) => state.openNewRecording);
  const rightPanelOpen = useWorkspaceStore((state) => state.rightPanelOpen);
  const toggleRightPanel = useWorkspaceStore((state) => state.toggleRightPanel);
  const theme = useWorkspaceStore((state) => state.theme);
  const toggleTheme = useWorkspaceStore((state) => state.toggleTheme);

  useEffect(() => {
    setModKey(modKeyPrefix());
    setMacOverlay(hasMacOverlayTrafficLights());
  }, []);

  return (
    <header
      data-tauri-drag-region={mobileHost ? undefined : ""}
      className={cn(
        "relative z-30 flex h-[calc(4rem_+_env(safe-area-inset-top))] shrink-0 items-center justify-between gap-4 pt-[env(safe-area-inset-top)] border-b border-[var(--glass-border)] bg-[color-mix(in_oklab,var(--shell-sidebar)_92%,transparent)] px-4 backdrop-blur-2xl",
        macOverlay && "pl-[86px] sm:pl-[92px]",
      )}
    >
      {/* Left: Brand and mobile navigation */}
      <div className="flex min-w-0 items-center gap-2 sm:min-w-[190px]">
        <button
          type="button"
          onClick={openMobileNav}
          aria-label="Open navigation menu"
          aria-expanded={mobileNavOpen}
          aria-controls={drawerId}
          className="flex size-9 items-center justify-center rounded-xl text-text-muted transition hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary md:hidden"
        >
          <Menu className="size-4" aria-hidden="true" />
        </button>

        <button
          type="button"
          onClick={openPalette}
          aria-label="Search meetings and notes"
          className="flex size-9 items-center justify-center rounded-xl text-text-muted transition hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary sm:hidden"
        >
          <Search className="size-4" aria-hidden="true" />
        </button>

        <Link
          href="/"
          aria-label={`${BRAND.productName} home`}
          className="flex items-center gap-2.5 rounded-xl px-1 py-1 transition hover:opacity-90"
        >
          <BrandMark className="size-8" />
          <span className="hidden text-[15px] font-semibold tracking-[-0.04em] text-text-primary sm:inline">
            {BRAND.productName}
          </span>
        </Link>
      </div>

      {/* Center: global search */}
      <div className="hidden min-w-0 max-w-[560px] flex-1 justify-center sm:flex">
        <button
          type="button"
          onClick={openPalette}
          aria-label={`Ask or search (${modKey}K)`}
          className="flex h-10 w-full items-center gap-2.5 rounded-xl border border-[var(--glass-border)] bg-[var(--glass-surface)] px-3.5 text-left text-[13px] text-text-muted shadow-[var(--glass-highlight),0_10px_28px_-24px_color-mix(in_oklab,black_45%,transparent)] transition hover:border-accent-primary/35 hover:bg-[var(--glass-surface-strong)] hover:text-text-primary hover:shadow-[var(--glass-highlight),0_14px_34px_-22px_color-mix(in_oklab,var(--brand-accent-primary)_40%,transparent)]"
        >
          <Search className="size-4 shrink-0 text-text-muted" aria-hidden="true" />
          <span className="flex-1 truncate">Search meetings, notes, and transcripts</span>
          <Kbd className="rounded-md">{modKey}K</Kbd>
        </button>
      </div>

      {/* Right: theme, record, assistant */}
      <div className="flex min-w-0 items-center justify-end gap-2 sm:min-w-[190px]">
        <button
          type="button"
          onClick={toggleTheme}
          aria-label={`Switch to ${theme === "dark" ? "light" : "dark"} theme`}
          title={`Switch to ${theme === "dark" ? "light" : "dark"} mode`}
          className="flex size-9 items-center justify-center rounded-xl border border-transparent text-text-muted transition hover:border-[var(--glass-border)] hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary"
        >
          <SunMoon className="size-3.5" aria-hidden="true" />
        </button>

        <Button
          variant="primary"
          size="md"
          className="rounded-full px-4 font-semibold"
          leading={<Mic className="size-3.5" />}
          onClick={openNewRecording}
        >
          Record
        </Button>

        {showRightToggle && (
          <button
            type="button"
            onClick={toggleRightPanel}
            aria-label={rightPanelOpen ? "Collapse assistant panel" : "Expand assistant panel"}
            title={rightPanelOpen ? "Hide AI Assistant panel" : "Show AI Assistant panel"}
            className="flex size-9 items-center justify-center rounded-xl border border-transparent text-text-muted transition hover:border-[var(--glass-border)] hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary"
          >
            {rightPanelOpen ? (
              <PanelRightClose className="size-3.5" aria-hidden="true" />
            ) : (
              <PanelRightOpen className="size-3.5" aria-hidden="true" />
            )}
          </button>
        )}
      </div>
    </header>
  );
}
