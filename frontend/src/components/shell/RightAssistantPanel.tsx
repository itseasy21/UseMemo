"use client";

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import {
  ArrowUp,
  ArrowUpRight,
  Bot,
  ChevronDown,
  ChevronsRight,
  Loader2,
  RotateCcw,
  Sparkles,
} from "lucide-react";

import {
  MEETINGS,
  PENDING_ACTIONS,
  meetingActionOwner,
  meetingHref,
  type Meeting,
} from "@/lib/demo-data";
import { formatTimestamp } from "@/lib/format";
import { askAssistant, listMeetings } from "@/lib/host";
import { useAssistantToken } from "@/hooks/use-host-event";
import { isImeComposing } from "@/lib/ime";
import { searchVault } from "@/lib/search";
import { formatHostError, isTauri } from "@/lib/tauri";
import { cn } from "@/lib/utils";
import { usePlayerStore } from "@/stores/player";
import { useWorkspaceStore } from "@/stores/workspace";

type ChatTurn = {
  id: string;
  role: "user" | "assistant";
  text: string;
  engineLabel?: string;
  citations?: Array<{
    label: string;
    href?: string;
    seekMs?: number;
  }>;
};

function segmentText(seg: Meeting["transcripts"][number]): string {
  return (seg.confirmedText || seg.unconfirmedText || "").trim();
}

function demoMeetingReply(
  meeting: Meeting,
  question: string,
): { text: string; citations: ChatTurn["citations"] } {
  const q = question.toLowerCase();
  const citations: NonNullable<ChatTurn["citations"]> = [];

  if (q.includes("action") || q.includes("task") || q.includes("todo") || q.includes("next step")) {
    const lines = meeting.actions.map((action) => {
      const owner = meetingActionOwner(meeting, action)?.name || action.ownerLabel || "Unassigned";
      const due = action.deadline ? `, due ${action.deadline}` : "";
      return `• ${action.task}: ${owner}${due}`;
    });
    return {
      text: lines.length
        ? `The next steps are:\n\n${lines.join("\n")}`
        : "No action items have been extracted from this meeting yet.",
      citations: meeting.transcripts.slice(0, 2).map((seg) => ({
        label: formatTimestamp(seg.startMs),
        seekMs: seg.startMs,
      })),
    };
  }

  const terms = q
    .replace(/[^\w\s]/g, " ")
    .split(/\s+/)
    .filter((word) => word.length > 2);
  const matches = meeting.transcripts.filter((seg) => {
    const body = segmentText(seg).toLowerCase();
    return body && terms.some((term) => body.includes(term));
  });

  if (matches.length > 0) {
    for (const seg of matches.slice(0, 3)) {
      citations.push({ label: formatTimestamp(seg.startMs), seekMs: seg.startMs });
    }
    return {
      text: `The most relevant part of the conversation is: “${segmentText(matches[0])}”${
        matches.length > 1
          ? ` There are ${matches.length - 1} other related transcript moments.`
          : ""
      }`,
      citations,
    };
  }

  const overview = meeting.summary.paragraphs.map((item) => item.text).join(" ");
  return {
    text:
      overview ||
      `“${meeting.title}” does not have enough transcript content yet. Record or transcribe the meeting, then ask again.`,
    citations: meeting.transcripts.slice(0, 2).map((seg) => ({
      label: formatTimestamp(seg.startMs),
      seekMs: seg.startMs,
    })),
  };
}

function engineLabel(engineId: string): string {
  if (engineId === "llama-cpp-gguf" || engineId === "litert-lm-sidecar") return "On-device LLM";
  if (engineId === "extractive-local") return "Transcript fallback";
  return "Local vault";
}

export function RightAssistantPanel({
  mode,
  meeting,
}: {
  mode: "home" | "meeting";
  meeting?: Meeting;
  activeSpeakerId?: string | null;
  currentMs?: number;
  onReload?: () => Promise<void>;
  onMutate?: (updater: (current: Meeting) => Meeting) => void;
}) {
  const rightPanelOpen = useWorkspaceStore((state) => state.rightPanelOpen);
  const setRightPanelOpen = useWorkspaceStore((state) => state.setRightPanelOpen);
  const aiPromptRequest = useWorkspaceStore((state) => state.aiPromptRequest);
  const clearAiPromptRequest = useWorkspaceStore((state) => state.clearAiPromptRequest);
  const seek = usePlayerStore((state) => state.seek);

  const [input, setInput] = useState("");
  const [thinking, setThinking] = useState(false);
  const [streamText, setStreamText] = useState("");
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  const [scopeToMeeting, setScopeToMeeting] = useState(Boolean(meeting));
  const [mobileSheet, setMobileSheet] = useState(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  const activeStreamRef = useRef<string | null>(null);
  const handledPromptNonceRef = useRef(0);
  const panelRef = useRef<HTMLElement>(null);
  const closeButtonRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    setScopeToMeeting(Boolean(meeting));
    setTurns([]);
    setInput("");
  }, [meeting?.id, mode]);

  useEffect(() => {
    scrollRef.current?.scrollTo({ top: scrollRef.current.scrollHeight, behavior: "smooth" });
  }, [turns, thinking, streamText]);

  useAssistantToken((payload) => {
    if (payload.streamId === activeStreamRef.current) {
      setStreamText((current) => current + payload.delta);
    }
  });

  useEffect(() => {
    const desktopQuery = window.matchMedia("(min-width: 768px)");
    const updateMobileSheet = () => setMobileSheet(!desktopQuery.matches);

    updateMobileSheet();
    desktopQuery.addEventListener("change", updateMobileSheet);
    return () => desktopQuery.removeEventListener("change", updateMobileSheet);
  }, []);

  useEffect(() => {
    if (!rightPanelOpen || !mobileSheet) return;

    const previouslyFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    closeButtonRef.current?.focus();

    return () => {
      if (previouslyFocused?.isConnected) {
        previouslyFocused.focus();
      }
    };
  }, [mobileSheet, rightPanelOpen]);

  const suggestedPrompts = useMemo(() => {
    if (meeting && scopeToMeeting) {
      return [
        "What happened in this meeting?",
        "What are the next steps?",
        "What did the other person say?",
      ];
    }
    return ["Summarize my latest meeting", "Find open follow-ups", "What blockers came up?"];
  }, [meeting, scopeToMeeting]);

  const runPrompt = useCallback(
    async (
      rawText: string,
      options?: { scopeOverride?: "vault" | "meeting"; preserveInput?: boolean },
    ) => {
      const trimmed = rawText.trim();
      if (!trimmed || thinking) return;

      const history = turns.slice(-10).map(({ role, text }) => ({ role, text }));
      const userTurn: ChatTurn = { id: `u-${Date.now()}`, role: "user", text: trimmed };
      const streamId =
        typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
          ? crypto.randomUUID()
          : `stream-${Date.now()}`;
      activeStreamRef.current = streamId;
      setStreamText("");
      setTurns((current) => [...current, userTurn]);
      if (!options?.preserveInput) setInput("");
      setThinking(true);

      const meetingScoped = Boolean(
        meeting && (options?.scopeOverride ? options.scopeOverride === "meeting" : scopeToMeeting),
      );
      const targetMeetingId = meetingScoped && meeting && !meeting.isDemo ? meeting.id : null;

      try {
        if (isTauri() && (!meeting || !meeting.isDemo)) {
          try {
            let effectiveMeetingId = targetMeetingId;
            if (!effectiveMeetingId && /\b(latest|recent|last)\b/i.test(trimmed)) {
              const meetings = await listMeetings();
              effectiveMeetingId = meetings?.[0]?.id ?? null;
            }
            const response = await askAssistant(trimmed, effectiveMeetingId, history, streamId);
            if (response) {
              setTurns((current) => [
                ...current,
                {
                  id: `a-${Date.now()}`,
                  role: "assistant",
                  text: response.answer,
                  engineLabel: engineLabel(response.engineId),
                  citations: response.citations.map((citation) => ({
                    label: citation.label,
                    href:
                      citation.meetingId && (!meeting || citation.meetingId !== meeting.id)
                        ? meetingHref(citation.meetingId)
                        : undefined,
                    seekMs: typeof citation.seekMs === "number" ? citation.seekMs : undefined,
                  })),
                },
              ]);
              return;
            }
          } catch (error) {
            setTurns((current) => [
              ...current,
              {
                id: `a-${Date.now()}`,
                role: "assistant",
                text: `I could not answer locally: ${formatHostError(error)}. Check AI Models and make sure the summary/chat model is installed.`,
                engineLabel: "Assistant error",
              },
            ]);
            return;
          }
        }

        if (meetingScoped && meeting) {
          const reply = demoMeetingReply(meeting, trimmed);
          setTurns((current) => [
            ...current,
            {
              id: `a-${Date.now()}`,
              role: "assistant",
              text: reply.text,
              engineLabel: "Demo transcript",
              citations: reply.citations,
            },
          ]);
          return;
        }

        const hits = searchVault(trimmed, 4);
        setTurns((current) => [
          ...current,
          {
            id: `a-${Date.now()}`,
            role: "assistant",
            text: hits.length
              ? hits.map((hit) => `• ${hit.meetingTitle}: ${hit.snippet}`).join("\n\n")
              : `I reviewed ${MEETINGS.length} local conversations and ${PENDING_ACTIONS.length} open action items, but did not find a direct match.`,
            engineLabel: "Demo vault",
            citations: hits.slice(0, 3).map((hit) => ({
              label: hit.meetingTitle,
              href: meetingHref(hit.meetingId),
            })),
          },
        ]);
      } finally {
        activeStreamRef.current = null;
        setStreamText("");
        setThinking(false);
      }
    },
    [meeting, scopeToMeeting, thinking, turns],
  );

  useEffect(() => {
    if (!aiPromptRequest || thinking || handledPromptNonceRef.current === aiPromptRequest.nonce) {
      return;
    }
    handledPromptNonceRef.current = aiPromptRequest.nonce;
    const promptScope = aiPromptRequest.scope;
    if (promptScope) setScopeToMeeting(promptScope === "meeting");
    clearAiPromptRequest();
    void runPrompt(aiPromptRequest.text, { scopeOverride: promptScope, preserveInput: true });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [aiPromptRequest?.nonce, thinking]);

  if (!rightPanelOpen) return null;

  const handleMobileSheetKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    if (!mobileSheet) return;

    if (event.key === "Escape") {
      if (isImeComposing(event)) return;
      event.preventDefault();
      setRightPanelOpen(false);
      return;
    }
    if (event.key !== "Tab") return;

    const panel = panelRef.current;
    if (!panel) return;
    const focusable = Array.from(
      panel.querySelectorAll<HTMLElement>(
        'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ).filter((element) => element.offsetParent !== null);
    if (focusable.length === 0) {
      event.preventDefault();
      return;
    }

    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  const conversationTitle = meeting && scopeToMeeting ? meeting.title : "All conversations";

  return (
    <>
      <button
        type="button"
        aria-label="Close assistant panel"
        onClick={() => setRightPanelOpen(false)}
        tabIndex={-1}
        className="fixed inset-0 z-30 bg-black/25 backdrop-blur-[2px] md:hidden"
      />
      <aside
        ref={panelRef}
        role={mobileSheet ? "dialog" : undefined}
        aria-modal={mobileSheet ? true : undefined}
        aria-label="AI assistant"
        onKeyDown={handleMobileSheetKeyDown}
        className="fixed inset-x-2 bottom-[calc(0.5rem_+_env(safe-area-inset-bottom))] top-[calc(4rem_+_env(safe-area-inset-top))] z-40 flex w-auto shrink-0 flex-col overflow-hidden rounded-[28px] border border-[var(--glass-border)] bg-[linear-gradient(180deg,color-mix(in_oklab,var(--shell-sidebar)_94%,transparent),color-mix(in_oklab,var(--brand-accent-secondary)_7%,var(--shell-sidebar)))] shadow-[0_24px_80px_-34px_color-mix(in_oklab,black_60%,transparent)] md:static md:z-auto md:h-full md:w-[320px] md:rounded-none md:border-y-0 md:border-r-0 md:shadow-[-18px_0_50px_-42px_color-mix(in_oklab,var(--brand-accent-primary)_45%,black)] xl:w-[360px] 2xl:w-[400px]"
      >
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--glass-border)] px-4">
          <div className="flex min-w-0 items-center gap-2.5">
            <span className="flex size-8 items-center justify-center rounded-full bg-accent-primary/12 text-accent-primary">
              <Bot className="size-4" aria-hidden="true" />
            </span>
            <div className="min-w-0">
              <p className="text-sm font-semibold tracking-[-0.01em] text-text-primary">
                Assistant
              </p>
              <p className="truncate text-[11px] text-text-muted">{conversationTitle}</p>
            </div>
          </div>
          <div className="flex items-center gap-1">
            {turns.length > 0 && (
              <button
                type="button"
                onClick={() => setTurns([])}
                aria-label="Start a new conversation"
                title="Start a new conversation"
                className="flex size-8 items-center justify-center rounded-full text-text-muted transition hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary"
              >
                <RotateCcw className="size-4" aria-hidden="true" />
              </button>
            )}
            <button
              ref={closeButtonRef}
              type="button"
              onClick={() => setRightPanelOpen(false)}
              aria-label="Collapse assistant panel"
              title="Collapse panel"
              className="flex size-8 items-center justify-center rounded-full text-text-muted transition hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary"
            >
              <ChevronDown className="size-4 md:hidden" aria-hidden="true" />
              <ChevronsRight className="hidden size-4 md:block" aria-hidden="true" />
            </button>
          </div>
        </header>

        <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto px-4 py-5">
          {turns.length === 0 ? (
            <div className="flex min-h-full flex-col justify-center pb-2">
              <div className="relative mb-4 overflow-hidden rounded-[26px] border border-[var(--glass-border)] bg-[var(--glass-surface)] p-5 shadow-[var(--glass-highlight),0_20px_50px_-36px_color-mix(in_oklab,var(--brand-accent-primary)_42%,black)]">
                <div
                  aria-hidden="true"
                  className="pointer-events-none absolute -right-14 -top-16 size-40 rounded-full bg-accent-primary/14 blur-2xl"
                />
                <div
                  aria-hidden="true"
                  className="pointer-events-none absolute -bottom-16 left-8 size-32 rounded-full bg-accent-secondary/12 blur-2xl"
                />
                <span className="relative flex size-11 items-center justify-center rounded-2xl bg-[linear-gradient(135deg,var(--brand-accent-primary),var(--brand-accent-secondary))] text-white shadow-[0_12px_24px_-14px_color-mix(in_oklab,var(--brand-accent-primary)_75%,transparent)]">
                  <Bot className="size-5" aria-hidden="true" />
                </span>
                <p className="relative mt-4 text-lg font-semibold tracking-[-0.02em] text-text-primary">
                  Ask about the conversation.
                </p>
                <p className="relative mt-1 text-[13px] leading-5 text-text-muted">
                  Answers are generated locally from the transcript, notes, slides, and prior chat
                  context.
                </p>
              </div>
              <div className="space-y-2">
                {suggestedPrompts.map((prompt) => (
                  <button
                    key={prompt}
                    type="button"
                    onClick={() => void runPrompt(prompt)}
                    className="flex w-full items-center gap-2 rounded-2xl border border-[var(--glass-border)] px-3.5 py-3 text-left text-[13px] text-text-primary transition hover:-translate-y-px hover:border-accent-primary/35 hover:bg-accent-primary/[0.06] hover:shadow-[0_10px_24px_-18px_color-mix(in_oklab,var(--brand-accent-primary)_50%,transparent)]"
                  >
                    <Sparkles
                      className="size-3.5 shrink-0 text-accent-primary"
                      aria-hidden="true"
                    />
                    {prompt}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="space-y-4">
              {turns.map((turn) => (
                <div
                  key={turn.id}
                  className={cn("flex", turn.role === "user" ? "justify-end" : "justify-start")}
                >
                  <div
                    className={cn(
                      "max-w-[88%] rounded-3xl px-4 py-3 text-[13px] leading-6",
                      turn.role === "user"
                        ? "rounded-br-md bg-[linear-gradient(135deg,var(--brand-accent-primary),var(--brand-accent-secondary))] text-white shadow-[0_10px_24px_-14px_color-mix(in_oklab,var(--brand-accent-primary)_65%,transparent)]"
                        : "rounded-bl-md bg-[var(--glass-surface-subtle)] text-text-primary",
                    )}
                  >
                    {turn.engineLabel && turn.role === "assistant" && (
                      <span className="mb-1 block text-[10px] font-semibold uppercase tracking-[0.1em] text-text-muted">
                        {turn.engineLabel}
                      </span>
                    )}
                    <p className="whitespace-pre-line">{turn.text}</p>
                    {turn.citations && turn.citations.length > 0 && (
                      <div className="mt-2.5 flex flex-wrap gap-1.5 border-t border-[var(--glass-border)] pt-2.5">
                        {turn.citations.map((citation, index) =>
                          citation.href ? (
                            <Link
                              key={index}
                              href={citation.href}
                              className="inline-flex items-center gap-1 rounded-full border border-accent-primary/25 px-2 py-0.5 text-[10.5px] font-medium text-accent-primary"
                            >
                              {citation.label}
                              <ArrowUpRight className="size-2.5" aria-hidden="true" />
                            </Link>
                          ) : (
                            <button
                              key={index}
                              type="button"
                              onClick={() => {
                                if (typeof citation.seekMs === "number") seek(citation.seekMs);
                              }}
                              className="tabular inline-flex items-center rounded-full border border-accent-primary/25 px-2 py-0.5 text-[10.5px] font-medium text-accent-primary"
                            >
                              {citation.label}
                            </button>
                          ),
                        )}
                      </div>
                    )}
                  </div>
                </div>
              ))}
              {streamText && (
                <div className="flex justify-start">
                  <div className="max-w-[88%] rounded-3xl rounded-bl-md bg-[var(--glass-surface-subtle)] px-4 py-3 text-[13px] leading-6 text-text-primary">
                    <span className="mb-1 block text-[10px] font-semibold uppercase tracking-[0.1em] text-text-muted">
                      On-device LLM
                    </span>
                    <p className="whitespace-pre-line">{streamText}</p>
                  </div>
                </div>
              )}
              {thinking && (
                <div className="flex items-center gap-2 text-[13px] text-text-muted">
                  <Loader2 className="size-4 animate-spin text-accent-primary" aria-hidden="true" />
                  Thinking locally…
                </div>
              )}
            </div>
          )}
        </div>

        <footer className="shrink-0 border-t border-[var(--glass-border)] p-3.5">
          {meeting && (
            <div className="mb-2 flex items-center gap-1 rounded-full bg-[var(--glass-surface-subtle)] p-1 text-[11px] font-medium">
              <button
                type="button"
                onClick={() => setScopeToMeeting(true)}
                className={cn(
                  "flex-1 rounded-full px-3 py-1.5 transition",
                  scopeToMeeting
                    ? "bg-[var(--glass-surface-strong)] text-text-primary"
                    : "text-text-muted",
                )}
              >
                This meeting
              </button>
              <button
                type="button"
                onClick={() => setScopeToMeeting(false)}
                className={cn(
                  "flex-1 rounded-full px-3 py-1.5 transition",
                  !scopeToMeeting
                    ? "bg-[var(--glass-surface-strong)] text-text-primary"
                    : "text-text-muted",
                )}
              >
                All meetings
              </button>
            </div>
          )}
          <div className="flex items-end gap-2 rounded-3xl border border-[var(--glass-border-strong)] bg-[var(--glass-surface)] p-2 focus-within:border-accent-primary/50">
            <textarea
              value={input}
              onChange={(event) => setInput(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.shiftKey) {
                  event.preventDefault();
                  if (isImeComposing(event)) return;
                  void runPrompt(input);
                }
              }}
              rows={2}
              placeholder={
                meeting && scopeToMeeting ? "Ask about this meeting…" : "Ask your vault…"
              }
              aria-label="Ask the AI assistant"
              className="max-h-32 min-h-10 flex-1 resize-none bg-transparent px-2 py-1.5 text-sm leading-5 text-text-primary outline-none placeholder:text-text-muted/70"
            />
            <button
              type="button"
              disabled={!input.trim() || thinking}
              onClick={() => void runPrompt(input)}
              aria-label="Send message"
              className="flex size-9 shrink-0 items-center justify-center rounded-full bg-[linear-gradient(135deg,var(--brand-accent-primary),var(--brand-accent-secondary))] text-white shadow-[0_10px_22px_-12px_color-mix(in_oklab,var(--brand-accent-primary)_70%,transparent)] transition hover:scale-105 hover:brightness-105 disabled:opacity-35"
            >
              <ArrowUp className="size-4" aria-hidden="true" />
            </button>
          </div>
          <p className="mt-2 text-center text-[10.5px] text-text-muted/75">
            Private on-device AI · timestamps jump to audio
          </p>
        </footer>
      </aside>
    </>
  );
}
