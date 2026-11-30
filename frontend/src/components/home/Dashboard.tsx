"use client";

import Link from "next/link";
import { Mic, ShieldCheck, Sparkles } from "lucide-react";

import { LocalRecordings } from "@/components/home/LocalRecordings";
import { AppShell } from "@/components/shell/AppShell";
import { buttonClass } from "@/components/ui/Button";
import { useWorkspaceStore } from "@/stores/workspace";

export function Dashboard() {
  const openNewRecording = useWorkspaceStore((state) => state.openNewRecording);

  return (
    <AppShell rightMode="home">
      <div className="mx-auto w-full max-w-[980px] px-5 pb-20 pt-8 sm:px-8 lg:px-10">
        <header className="flex flex-wrap items-end justify-between gap-5 border-b border-[var(--glass-border)] pb-6">
          <div>
            <div className="flex items-center gap-2 text-xs font-medium text-text-muted">
              <ShieldCheck className="size-3.5 text-accent-primary" aria-hidden="true" />
              Private on this device
            </div>
            <h1 className="mt-2 text-3xl font-semibold tracking-[-0.04em] text-text-primary sm:text-4xl">
              Meetings
            </h1>
            <p className="mt-2 max-w-xl text-sm leading-6 text-text-muted">
              Record conversations, transcribe both sides, and ask questions without sending
              anything to the cloud.
            </p>
          </div>
          <div className="flex items-center gap-2">
            <Link
              href="/models/"
              className={buttonClass({
                variant: "secondary",
                size: "md",
                className: "rounded-full",
              })}
            >
              <Sparkles className="size-4 text-accent-primary" aria-hidden="true" />
              AI models
            </Link>
            <button
              type="button"
              onClick={openNewRecording}
              className="inline-flex h-10 items-center gap-2 rounded-full bg-accent-primary px-4 text-sm font-semibold text-[#06110f] transition hover:brightness-105"
            >
              <Mic className="size-4" aria-hidden="true" />
              Record
            </button>
          </div>
        </header>

        <div className="mt-7 flex items-end justify-between gap-4">
          <div>
            <h2 className="text-xl font-semibold tracking-[-0.025em] text-text-primary">
              Recent conversations
            </h2>
            <p className="mt-1 text-xs text-text-muted">Your local vault</p>
          </div>
        </div>

        <div className="mt-4">
          <LocalRecordings />
        </div>
      </div>
    </AppShell>
  );
}
