"use client";

import { useCallback, useEffect, useMemo, useState } from "react";
import Link from "next/link";
import { Check, ChevronRight, ListChecks, Loader2 } from "lucide-react";

import { useMeetingChanged } from "@/hooks/use-host-event";
import { MEETINGS, meetingHref } from "@/lib/demo-data";
import { listActionQueue, updateSynthesisItem, type ActionQueueItemRecord } from "@/lib/host";
import { formatHostError, isTauri } from "@/lib/tauri";
import { cn } from "@/lib/utils";
import { useWorkspaceStore } from "@/stores/workspace";

function demoActionQueue(): ActionQueueItemRecord[] {
  return MEETINGS.flatMap((meeting) =>
    meeting.actions.map((action) => ({
      id: `${meeting.id}-${action.id}`,
      meetingId: meeting.id,
      meetingTitle: meeting.title,
      meetingCreatedAt: new Date(meeting.startedAtISO).getTime(),
      content: action.task,
      owner: action.ownerLabel ?? null,
      deadline: action.deadline ?? null,
      isCompleted: Boolean(action.done),
      isUserEdited: Boolean(action.userEdited),
      evidenceRefsJson: "[]",
    })),
  );
}

export function FollowUpQueue() {
  const pushToast = useWorkspaceStore((state) => state.pushToast);
  const [hosted, setHosted] = useState<boolean | null>(null);
  const [items, setItems] = useState<ActionQueueItemRecord[] | null>(null);
  const [showCompleted, setShowCompleted] = useState(false);
  const [updatingIds, setUpdatingIds] = useState<Record<string, boolean>>({});

  const refresh = useCallback(async () => {
    if (!isTauri()) {
      setItems(demoActionQueue());
      return;
    }
    setItems((await listActionQueue()) ?? []);
  }, []);

  useEffect(() => {
    setHosted(isTauri());
    void refresh();
  }, [refresh]);

  useMeetingChanged(() => {
    void refresh();
  });

  const openCount = useMemo(
    () => (items ?? []).filter((item) => !item.isCompleted).length,
    [items],
  );
  const completedCount = (items?.length ?? 0) - openCount;
  const visibleItems = useMemo(() => {
    const rows = items ?? [];
    return showCompleted ? rows : rows.filter((item) => !item.isCompleted);
  }, [items, showCompleted]);

  const toggleItem = async (item: ActionQueueItemRecord) => {
    if (updatingIds[item.id]) return;
    const next = !item.isCompleted;
    setItems(
      (current) =>
        current?.map((row) => (row.id === item.id ? { ...row, isCompleted: next } : row)) ??
        current,
    );
    if (!hosted) return;

    setUpdatingIds((current) => ({ ...current, [item.id]: true }));
    try {
      await updateSynthesisItem(item.id, { isCompleted: next });
    } catch (error) {
      setItems(
        (current) =>
          current?.map((row) => (row.id === item.id ? { ...row, isCompleted: !next } : row)) ??
          current,
      );
      pushToast("Could not update follow-up", formatHostError(error), "danger");
    } finally {
      setUpdatingIds((current) => ({ ...current, [item.id]: false }));
    }
  };

  if (hosted === null || items === null || items.length === 0) return null;

  return (
    <section aria-labelledby="follow-up-queue-heading" className="panel overflow-hidden">
      <header className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--glass-border)] px-5 py-4">
        <div className="flex items-center gap-3">
          <span className="flex size-9 items-center justify-center rounded-2xl bg-accent-primary/12 text-accent-primary">
            <ListChecks className="size-4" aria-hidden="true" />
          </span>
          <div>
            <h2
              id="follow-up-queue-heading"
              className="text-[15px] font-semibold tracking-[-0.01em] text-text-primary"
            >
              Follow-ups
            </h2>
            <p className="text-xs text-text-muted">
              {openCount} open{completedCount > 0 ? ` · ${completedCount} done` : ""}
            </p>
          </div>
        </div>
        {completedCount > 0 && (
          <button
            type="button"
            onClick={() => setShowCompleted((current) => !current)}
            className="rounded-full px-3 py-1.5 text-xs font-medium text-text-muted transition hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary"
          >
            {showCompleted ? "Hide done" : "Show done"}
          </button>
        )}
      </header>

      <div className="max-h-[26rem] divide-y divide-[var(--glass-border)] overflow-y-auto">
        {visibleItems.map((item) => {
          const updating = Boolean(updatingIds[item.id]);
          return (
            <div key={item.id} className="flex items-start gap-3 px-5 py-3.5">
              <button
                type="button"
                role="checkbox"
                aria-checked={item.isCompleted}
                aria-label={`${item.isCompleted ? "Mark open" : "Mark done"}: ${item.content}`}
                disabled={updating}
                onClick={() => void toggleItem(item)}
                className={cn(
                  "mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-md border transition",
                  item.isCompleted
                    ? "border-accent-primary bg-accent-primary text-white"
                    : "border-[var(--glass-border-strong)] bg-[var(--glass-surface-subtle)] hover:border-accent-primary/55",
                )}
              >
                {updating ? (
                  <Loader2 className="size-3 animate-spin" aria-hidden="true" />
                ) : item.isCompleted ? (
                  <Check className="size-3" aria-hidden="true" />
                ) : null}
              </button>

              <div className="min-w-0 flex-1">
                <p
                  className={cn(
                    "text-[13px] leading-5 text-text-primary",
                    item.isCompleted && "line-through opacity-55",
                  )}
                >
                  {item.content}
                </p>
                <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-text-muted">
                  {item.owner && item.owner !== "Unassigned" && <span>{item.owner}</span>}
                  {item.deadline && item.deadline !== "Not specified" && (
                    <span>Due {item.deadline}</span>
                  )}
                  <Link
                    href={meetingHref(item.meetingId)}
                    className="inline-flex items-center gap-0.5 font-medium text-accent-primary hover:underline"
                  >
                    {item.meetingTitle}
                    <ChevronRight className="size-3" aria-hidden="true" />
                  </Link>
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
}
