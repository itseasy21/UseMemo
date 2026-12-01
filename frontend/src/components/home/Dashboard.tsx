"use client";

import { Mic, ShieldCheck, Sparkles, Wand2 } from "lucide-react";

import { FollowUpQueue } from "@/components/home/FollowUpQueue";
import { LocalRecordings } from "@/components/home/LocalRecordings";
import { AppShell } from "@/components/shell/AppShell";
import { Button } from "@/components/ui/Button";
import { useWorkspaceStore } from "@/stores/workspace";

export function Dashboard() {
  const openOnboarding = useWorkspaceStore((state) => state.openOnboarding);
  return (
    <AppShell rightMode="home">
      <div className="mx-auto w-full max-w-[980px] px-5 pb-20 pt-8 sm:px-8 lg:px-10">
        <header className="panel relative flex flex-wrap items-end justify-between gap-5 overflow-hidden p-6 sm:p-7">
          <div
            aria-hidden="true"
            className="pointer-events-none absolute -right-24 -top-28 size-72 rounded-full bg-accent-primary/14 blur-3xl"
          />
          <div
            aria-hidden="true"
            className="pointer-events-none absolute -bottom-32 left-1/3 size-56 rounded-full bg-accent-secondary/10 blur-3xl"
          />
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
            <div className="relative z-10 mt-5 flex flex-wrap gap-2">
              {[
                [Mic, "Dual-channel capture"],
                [Sparkles, "Transcript-based AI"],
                [ShieldCheck, "Private local vault"],
              ].map(([Icon, label]) => (
                <span
                  key={label as string}
                  className="glass-subtle inline-flex items-center gap-2 rounded-full px-3 py-1.5 text-xs font-medium text-text-primary"
                >
                  <Icon className="size-3.5 text-accent-primary" aria-hidden="true" />
                  {label as string}
                </span>
              ))}
            </div>
          </div>
          <div className="relative z-10 ml-auto self-start">
            <Button
              variant="secondary"
              size="sm"
              leading={<Wand2 className="size-3.5" />}
              onClick={openOnboarding}
            >
              Setup guide
            </Button>
          </div>
        </header>

        <div className="mt-6">
          <FollowUpQueue />
        </div>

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
