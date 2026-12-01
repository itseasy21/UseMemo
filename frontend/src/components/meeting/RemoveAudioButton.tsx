"use client";

import { useState } from "react";
import { VolumeX } from "lucide-react";

import { Button } from "@/components/ui/Button";
import { Dialog } from "@/components/ui/Dialog";
import type { Meeting } from "@/lib/demo-data";
import { formatBytes } from "@/lib/format";
import { deleteMeetingAudio } from "@/lib/host";
import { formatHostError, isTauri } from "@/lib/tauri";
import { useWorkspaceStore } from "@/stores/workspace";

export function RemoveAudioButton({
  meeting,
  onMutate,
}: {
  meeting: Meeting;
  onMutate?: (updater: (current: Meeting) => Meeting) => void;
}) {
  const pushToast = useWorkspaceStore((state) => state.pushToast);
  const [confirming, setConfirming] = useState(false);
  const [removing, setRemoving] = useState(false);

  const handleRemove = async () => {
    if (removing) return;
    if (!isTauri() || meeting.isDemo) {
      setConfirming(false);
      return;
    }
    setRemoving(true);
    try {
      const outcome = await deleteMeetingAudio(meeting.id);
      if (outcome) {
        onMutate?.((current) => ({
          ...current,
          audioFilePath: null,
          systemAudioFilePath: null,
          systemAudioStartedAtMs: 0,
        }));
        pushToast(
          "Retained audio removed",
          outcome.removedFiles > 0
            ? `Freed ${formatBytes(outcome.removedBytes)}. Transcript, notes, slides, and summary were kept.`
            : "Transcript, notes, slides, and summary were kept.",
          "success",
        );
      }
      setConfirming(false);
    } catch (error) {
      pushToast("Could not remove audio", formatHostError(error), "danger");
    } finally {
      setRemoving(false);
    }
  };

  return (
    <>
      <button
        type="button"
        onClick={() => setConfirming(true)}
        title="Remove retained audio"
        aria-label={`Remove retained audio for ${meeting.title}`}
        className="flex size-8 items-center justify-center rounded-xl text-text-muted transition hover:bg-[var(--glass-surface-subtle)] hover:text-recording-pulse"
      >
        <VolumeX className="size-4" aria-hidden="true" />
      </button>

      <Dialog
        open={confirming}
        onOpenChange={(open) => {
          if (!open && !removing) setConfirming(false);
        }}
        title="Remove retained audio?"
        description="The transcript, notes, slide captures, and AI summary stay in your vault. Audio playback and future transcription from this recording will no longer be available."
        size="sm"
        footer={
          <div className="ml-auto flex items-center gap-2">
            <Button
              variant="secondary"
              size="sm"
              autoFocus
              disabled={removing}
              onClick={() => setConfirming(false)}
            >
              Cancel
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={removing}
              onClick={() => void handleRemove()}
            >
              {removing ? "Removing…" : "Remove audio"}
            </Button>
          </div>
        }
      >
        <p className="text-xs leading-5 text-text-muted">
          This can free substantial local storage after transcription. It cannot be undone.
        </p>
      </Dialog>
    </>
  );
}
