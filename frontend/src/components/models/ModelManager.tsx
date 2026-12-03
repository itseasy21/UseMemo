"use client";

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  AudioLines,
  Check,
  ChevronDown,
  Cpu,
  Download,
  FileJson,
  FolderOpen,
  HardDrive,
  Loader2,
  Mic,
  RefreshCw,
  Search,
  ShieldCheck,
  Sparkles,
  Trash2,
} from "lucide-react";

import { AppShell } from "@/components/shell/AppShell";
import { Button } from "@/components/ui/Button";
import { Pill } from "@/components/ui/Pill";
import { ProgressBar } from "@/components/ui/ProgressBar";
import { BRAND } from "@/generated/brand";
import { useModelDownloadProgress } from "@/hooks/use-host-event";
import { DEMO_HARDWARE, DEMO_MODELS, type DemoModelStatus } from "@/lib/demo-data";
import { formatBytes } from "@/lib/format";
import {
  cancelModelDownload,
  createEncryptedBackup,
  deleteEncryptedBackup,
  deleteModel,
  downloadModel,
  exportDiagnostics,
  getBrandConfig,
  listEncryptedBackups,
  listModels,
  openBackupsFolder,
  probeMicrophone,
  restoreEncryptedBackup,
  restartApp,
  runSystemCheck,
  setAccelerationMode,
  verifyModel,
  type BackupFileRecord,
  type HardwareProfileRecord,
  type MicrophoneProbeOutcomeRecord,
  type ModelFileRecord,
  type SystemCheckRecord,
} from "@/lib/host";
import { isMobileHostPlatform } from "@/lib/platform";
import { LEGACY_SYNTHESIS_MODEL_IDS } from "@/lib/legacy-models";
import { formatHostError, isTauri } from "@/lib/tauri";
import { cn } from "@/lib/utils";
import { useWorkspaceStore } from "@/stores/workspace";

type CatalogItem = {
  id: string;
  name: string;
  roleLabel: string;
  isSynthesis: boolean;
  isSearch: boolean;
  isOcr: boolean;
  repo: string;
  description: string;
  files: ModelFileRecord[];
  accelerator: string;
  minRamGb: number;
  recommended: boolean;
  cleanupOnly: boolean;
  status: DemoModelStatus;
  progress: number;
  installedBytes: number;
};

const FRIENDLY_NAMES: Record<
  string,
  { title: string; subtitle: string; summary: string; badge?: string }
> = {
  "whisper-large-v3-turbo": {
    title: "Whisper Large v3 Turbo",
    subtitle: "Best-quality voice recognition",
    summary:
      "Most accurate local transcription for difficult audio, accents, and multi-speaker meetings. 574 MB.",
    badge: "Best quality",
  },
  "whisper-small": {
    title: "Whisper Small",
    subtitle: "Lightweight voice recognition",
    summary:
      "Fast lightweight multilingual transcription with strong accuracy on everyday hardware.",
    badge: "Lightweight",
  },
  "parakeet-unified-en": {
    title: "Parakeet Unified EN",
    subtitle: "Fast English-only voice recognition",
    summary:
      "Very fast English transcription with punctuation and capitalization. Recommended when your meetings are English-only. 477 MB.",
    badge: "Recommended for English",
  },
  "qwen3.5-4b": {
    title: "Qwen 3.5 4B",
    subtitle: "Lightweight summaries and chat",
    summary: "Fast local LLM for transcript-based summaries, action items, and conversational Q&A.",
    badge: "Lightweight",
  },
  "ocrs-text": {
    title: "Ocrs Text",
    subtitle: "Slide and screenshot OCR",
    summary: "Compact local OCR for extracting text from meeting slides and shared screens. 12 MB.",
    badge: "Linux",
  },
  "gemma-4-e2b-litert": {
    title: "Gemma 4 E2B LiteRT",
    subtitle: "Fast efficient summaries and chat",
    summary:
      "Runs on Google's LiteRT-LM runtime for lower CPU use, fast GPU acceleration, and grounded meeting answers.",
    badge: "Recommended",
  },
  "gemma-4-e4b-litert": {
    title: "Gemma 4 E4B LiteRT",
    subtitle: "Best-quality summaries and chat",
    summary:
      "Higher-quality LiteRT-LM reasoning for complex multi-speaker meetings and nuanced follow-up questions.",
    badge: "Best quality",
  },
  "gemma-4-e4b-it": {
    title: "Gemma 4 E4B",
    subtitle: "Legacy high-quality summaries",
    summary: "Previous GGUF model kept for existing installations.",
    badge: "Legacy",
  },
  "multilingual-e5-small": {
    title: "Multilingual E5 Small",
    subtitle: "Multilingual semantic search",
    summary:
      "Finds related meeting content even when the exact words do not match. Supports multilingual vaults.",
    badge: "Recommended",
  },
  "bge-small-en": {
    title: "BGE Small EN",
    subtitle: "Lightweight English semantic search",
    summary: "Very small English-only embedding model for fast semantic search on modest hardware.",
    badge: "Lightweight",
  },
};

const DISPLAY_ORDER: Record<string, number> = {
  "whisper-small": 1,
  "parakeet-unified-en": 2,
  "whisper-large-v3-turbo": 3,
  "ocrs-text": 5,
  "gemma-4-e2b-litert": 10,
  "gemma-4-e4b-litert": 11,
  "qwen3.5-4b": 12,
  "gemma-4-e4b-it": 13,
  "multilingual-e5-small": 20,
  "bge-small-en": 21,
};

function formatModelDisplayName(id: string): string {
  if (FRIENDLY_NAMES[id]) return FRIENDLY_NAMES[id].title;
  return id
    .split("-")
    .map((part) => {
      if (/^e\d+b$/i.test(part) || /^it$/i.test(part) || /^q\d/i.test(part)) {
        return part.toUpperCase();
      }
      return part.charAt(0).toUpperCase() + part.slice(1);
    })
    .join(" ");
}

function roleLabelFor(role: string): {
  label: string;
  isSynthesis: boolean;
  isSearch: boolean;
  isOcr: boolean;
} {
  const base = { isSynthesis: false, isSearch: false, isOcr: false };
  switch (role) {
    case "asr":
      return { ...base, label: "Voice to Text" };
    case "fallback_asr":
      return { ...base, label: "Compact Voice to Text" };
    case "slm":
      return { ...base, label: "Meeting Summary", isSynthesis: true };
    case "pro_slm":
      return { ...base, label: "Pro Meeting Summary", isSynthesis: true };
    case "search_embedding":
      return { ...base, label: "Semantic Search", isSearch: true };
    case "slide_ocr":
      return { ...base, label: "Slide OCR", isOcr: true };
    default:
      return {
        ...base,
        label: role,
        isSynthesis: role.toLowerCase().includes("synthesis") || role.toLowerCase().includes("slm"),
      };
  }
}

function totalBytes(files: ModelFileRecord[]): number {
  return files.reduce((sum, file) => sum + file.sizeBytes, 0);
}

function GlassModelCard({
  model,
  selected,
  busyDelete,
  busyVerify,
  onDownload,
  onCancel,
  onDelete,
  onPrefer,
  onVerify,
  canPrefer = true,
}: {
  model: CatalogItem;
  selected: boolean;
  busyDelete: boolean;
  busyVerify: boolean;
  onDownload: () => void;
  onCancel: () => void;
  onDelete: () => void;
  onPrefer: () => void;
  onVerify: () => void;
  canPrefer?: boolean;
}) {
  const Icon = model.isSearch ? Search : model.isSynthesis ? Sparkles : AudioLines;
  const size = totalBytes(model.files);
  const friendly = FRIENDLY_NAMES[model.id];
  const isInstalled = model.status === "installed";
  const isDownloading = model.status === "downloading";

  return (
    <article
      aria-labelledby={`model-${model.id}-name`}
      className={cn(
        "panel group relative flex flex-col justify-between p-5 transition-all duration-200",
        isInstalled &&
          "border-accent-primary/25 bg-[color-mix(in_oklab,var(--brand-accent-primary)_4%,var(--glass-surface))]",
      )}
    >
      <div>
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <span
              className={cn(
                "flex size-11 shrink-0 items-center justify-center rounded-2xl border transition-colors",
                isInstalled
                  ? "border-accent-primary/30 bg-accent-primary/14 text-accent-primary shadow-[0_0_20px_-4px_color-mix(in_oklab,var(--brand-accent-primary)_40%,transparent)]"
                  : "border-[var(--glass-border-strong)] bg-[var(--glass-surface-subtle)] text-text-muted",
              )}
            >
              <Icon className="size-5" aria-hidden="true" />
            </span>
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <h3
                  id={`model-${model.id}-name`}
                  className="text-[15px] font-semibold tracking-[-0.015em] text-text-primary"
                >
                  {model.name}
                </h3>
                {friendly?.badge && !isInstalled && <Pill tone="accent">{friendly.badge}</Pill>}
                {!friendly?.badge && model.recommended && !isInstalled && (
                  <Pill tone="accent">Recommended</Pill>
                )}
                {selected && isInstalled && (
                  <Pill tone="accent" icon={<Check className="size-2.5" />}>
                    Active
                  </Pill>
                )}
                {!selected && isInstalled && (
                  <Pill tone="success" icon={<Check className="size-2.5" />}>
                    Ready
                  </Pill>
                )}
              </div>
              <p className="mt-0.5 text-[12px] font-medium text-text-muted">
                {friendly?.subtitle ?? model.roleLabel}
              </p>
            </div>
          </div>
          <span className="tabular shrink-0 rounded-full border border-[var(--glass-border)] bg-[var(--glass-surface-subtle)] px-2.5 py-1 text-[11px] font-medium text-text-muted">
            {formatBytes(size)}
          </span>
        </div>

        <p className="mt-3.5 text-[12.5px] leading-[1.6] text-text-muted">
          {friendly?.summary ?? model.description}
        </p>
      </div>

      {isDownloading && (
        <div className="mt-4 rounded-xl border border-amber-500/25 bg-amber-500/[0.06] p-3">
          <div className="mb-1.5 flex items-center justify-between text-[11.5px]">
            <span className="flex items-center gap-1.5 font-medium text-text-primary">
              <Loader2 className="size-3.5 animate-spin text-amber-400" aria-hidden="true" />
              Downloading…
            </span>
            <span className="tabular text-text-muted">
              {Math.round(model.progress)}% · {formatBytes((size * model.progress) / 100)}
            </span>
          </div>
          <ProgressBar
            value={model.progress}
            label={`${model.name} download progress`}
            size="xs"
            tone="warning"
          />
        </div>
      )}

      <div className="mt-5 flex items-center justify-between gap-2 border-t border-[var(--glass-border)] pt-3.5">
        <span className="flex items-center gap-1.5 text-[11px] text-text-muted">
          <Cpu className="size-3.5 text-accent-primary/80" aria-hidden="true" />
          <span>{model.accelerator.split("/")[0]?.trim() || "Local GPU"}</span>
          <span className="opacity-40">·</span>
          <span>{model.minRamGb} GB+ RAM</span>
        </span>

        <div className="flex items-center gap-1.5">
          {model.status === "available" && (
            <Button
              variant="primary"
              size="sm"
              leading={<Download className="size-3.5" />}
              onClick={onDownload}
            >
              Download
            </Button>
          )}
          {isDownloading && (
            <Button variant="secondary" size="sm" onClick={onCancel}>
              Cancel
            </Button>
          )}
          {isInstalled && !selected && canPrefer && (
            <Button
              variant="secondary"
              size="sm"
              leading={<Sparkles className="size-3.5" />}
              onClick={onPrefer}
            >
              Set Active
            </Button>
          )}
          {isInstalled && (
            <Button
              variant="ghost"
              size="sm"
              leading={
                busyVerify ? (
                  <Loader2 className="size-3.5 animate-spin" />
                ) : (
                  <ShieldCheck className="size-3.5" />
                )
              }
              disabled={busyVerify}
              onClick={onVerify}
            >
              Verify
            </Button>
          )}
          {isInstalled && (
            <button
              type="button"
              onClick={onDelete}
              disabled={busyDelete}
              aria-label={`Remove ${model.name}`}
              title="Remove downloaded model from disk"
              className="flex size-8 items-center justify-center rounded-xl border border-transparent text-text-muted transition hover:border-recording-pulse/30 hover:bg-recording-pulse/10 hover:text-recording-pulse disabled:opacity-40"
            >
              {busyDelete ? (
                <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
              ) : (
                <Trash2 className="size-3.5" aria-hidden="true" />
              )}
            </button>
          )}
        </div>
      </div>
    </article>
  );
}

function demoCatalogInitial(): CatalogItem[] {
  return DEMO_MODELS.map((m) => ({
    id: m.id,
    name: formatModelDisplayName(m.id),
    roleLabel: m.role,
    isSynthesis: m.role.toLowerCase().includes("synthesis"),
    isSearch: false,
    isOcr: m.role === "slide_ocr",
    repo: m.repo,
    description: m.description,
    files: m.files,
    accelerator: m.accelerator,
    minRamGb: m.minRamGb,
    recommended: m.recommended,
    cleanupOnly: LEGACY_SYNTHESIS_MODEL_IDS.has(m.id),
    status: m.status === "downloading" ? "available" : m.status,
    progress: m.status === "installed" ? 100 : 0,
    installedBytes: m.status === "installed" ? totalBytes(m.files) : 0,
  }));
}

export function ModelManager() {
  const mobileHost = isMobileHostPlatform();
  const pushToast = useWorkspaceStore((state) => state.pushToast);
  const selectedMicrophone = useWorkspaceStore((state) => state.selectedMicrophone);
  const selectedModelId = useWorkspaceStore((state) => state.selectedModelId);
  const setSelectedModel = useWorkspaceStore((state) => state.setSelectedModel);
  const selectedAsrModelId = useWorkspaceStore((state) => state.selectedAsrModelId);
  const setSelectedAsrModel = useWorkspaceStore((state) => state.setSelectedAsrModel);

  const [native, setNative] = useState(false);
  const [catalog, setCatalog] = useState<CatalogItem[]>(demoCatalogInitial);
  const [hardware, setHardware] = useState<HardwareProfileRecord | null>(null);
  const [accelerationMode, setAccelerationModeState] = useState<"auto" | "cpu" | "gpu">("auto");
  const [modelsDir, setModelsDir] = useState<string>(
    `~/Library/Application Support/${BRAND.storageDirName}/models/`,
  );
  const [deletingIds, setDeletingIds] = useState<Record<string, boolean>>({});
  const [verifyingIds, setVerifyingIds] = useState<Record<string, boolean>>({});
  const [availableBytes, setAvailableBytes] = useState<number | null>(null);
  const [exportingDiag, setExportingDiag] = useState(false);
  const [systemChecks, setSystemChecks] = useState<SystemCheckRecord[]>([]);
  const [runningChecks, setRunningChecks] = useState(false);
  const [testingMic, setTestingMic] = useState(false);
  const [micProbe, setMicProbe] = useState<MicrophoneProbeOutcomeRecord | null>(null);
  const [backupPassphrase, setBackupPassphrase] = useState("");
  const [backups, setBackups] = useState<BackupFileRecord[]>([]);
  const [creatingBackup, setCreatingBackup] = useState(false);
  const [restoringBackup, setRestoringBackup] = useState<string | null>(null);
  const [confirmingRestore, setConfirmingRestore] = useState<string | null>(null);
  const [confirmingBackupDelete, setConfirmingBackupDelete] = useState<string | null>(null);
  const [deletingBackup, setDeletingBackup] = useState<string | null>(null);
  const [restoreStaged, setRestoreStaged] = useState(false);
  const inFlightDownloads = useRef<Set<string>>(new Set());

  const refreshHub = useCallback(async () => {
    if (!isTauri()) return;
    const [hub, brandCfg] = await Promise.all([listModels(), getBrandConfig()]);
    if (brandCfg?.modelsDir) {
      setModelsDir(brandCfg.modelsDir);
    }
    if (!hub) return;
    setHardware(hub.hardware);
    setAccelerationModeState(hub.accelerationMode);
    setAvailableBytes(hub.availableBytes);
    setCatalog((prev) => {
      const prevMap = new Map(prev.map((item) => [item.id, item]));
      return hub.models.map((entry) => {
        const current = prevMap.get(entry.artifact.id);
        const isDownloading = inFlightDownloads.current.has(entry.artifact.id);
        const { label, isSynthesis, isSearch, isOcr } = roleLabelFor(entry.artifact.role);
        return {
          id: entry.artifact.id,
          name: formatModelDisplayName(entry.artifact.id),
          roleLabel: label,
          isSynthesis,
          isSearch,
          isOcr,
          repo: entry.artifact.repo,
          description: entry.artifact.description,
          files: entry.artifact.files,
          accelerator: entry.artifact.accelerator,
          minRamGb: entry.artifact.minRamGb,
          recommended: entry.artifact.recommended,
          cleanupOnly: Boolean(entry.cleanupOnly),
          status: entry.installed ? "installed" : isDownloading ? "downloading" : "available",
          progress: entry.installed ? 100 : isDownloading ? (current?.progress ?? 2) : 0,
          installedBytes: entry.installedBytes,
        };
      });
    });
  }, []);

  const refreshBackups = useCallback(async () => {
    if (!isTauri()) return;
    try {
      setBackups((await listEncryptedBackups()) ?? []);
    } catch {
      setBackups([]);
    }
  }, []);

  useEffect(() => {
    if (native) void refreshBackups();
  }, [native, refreshBackups]);

  const handleCreateBackup = async () => {
    if (!native || creatingBackup) return;
    setCreatingBackup(true);
    try {
      const outcome = await createEncryptedBackup(backupPassphrase);
      if (outcome) {
        setBackupPassphrase("");
        await refreshBackups();
        pushToast(
          "Encrypted backup created",
          `${formatBytes(outcome.bytes)} · stored in the local backups folder`,
          "success",
        );
      }
    } catch (error) {
      pushToast("Backup failed", formatHostError(error), "danger");
    } finally {
      setCreatingBackup(false);
    }
  };

  const handleRestoreBackup = (filename: string) => {
    if (!native || restoringBackup) return;
    setConfirmingBackupDelete(null);
    setConfirmingRestore(filename);
  };

  const performRestoreBackup = async (filename: string) => {
    if (!native || restoringBackup) return;
    setConfirmingRestore(null);
    setRestoringBackup(filename);
    try {
      const outcome = await restoreEncryptedBackup(filename, backupPassphrase);
      if (outcome?.restartRequired) {
        setBackupPassphrase("");
        setRestoreStaged(true);
        pushToast(
          "Restore ready",
          "Restart UseMemo to replace the current vault with this backup.",
          "accent",
        );
      }
    } catch (error) {
      pushToast("Restore failed", formatHostError(error), "danger");
    } finally {
      setRestoringBackup(null);
    }
  };

  const handleDeleteBackup = (filename: string) => {
    if (!native || deletingBackup) return;
    setConfirmingRestore(null);
    setConfirmingBackupDelete(filename);
  };

  const performDeleteBackup = async (filename: string) => {
    if (!native || deletingBackup) return;
    setConfirmingBackupDelete(null);
    setDeletingBackup(filename);
    try {
      await deleteEncryptedBackup(filename);
      await refreshBackups();
      pushToast("Backup deleted", filename, "success");
    } catch (error) {
      pushToast("Could not delete backup", formatHostError(error), "danger");
    } finally {
      setDeletingBackup(null);
    }
  };

  const handleOpenBackups = async () => {
    try {
      await openBackupsFolder();
    } catch (error) {
      pushToast("Could not open backups", formatHostError(error), "danger");
    }
  };

  const handleAccelerationMode = useCallback(
    async (mode: "auto" | "cpu" | "gpu") => {
      setAccelerationModeState(mode);
      if (!isTauri()) return;
      const saved = await setAccelerationMode(mode);
      if (saved) {
        setAccelerationModeState(saved);
        pushToast(
          "Acceleration preference saved",
          mode === "cpu"
            ? "Transcription, summaries, and chat will use the CPU."
            : mode === "gpu"
              ? "Transcription, summaries, and chat will try the GPU first, with CPU fallback."
              : "UseMemo will choose GPU acceleration when it is available.",
          "success",
        );
        await refreshHub();
      }
    },
    [pushToast, refreshHub],
  );

  useEffect(() => {
    const hosted = isTauri();
    setNative(hosted);
    if (hosted) {
      void refreshHub();
    }
  }, [refreshHub]);

  useModelDownloadProgress((payload) => {
    setCatalog((previous) =>
      previous.map((item) => {
        if (item.id !== payload.artifactId) return item;
        const complete = payload.phase === "complete";
        return {
          ...item,
          status: complete ? "installed" : "downloading",
          progress: payload.percent,
          installedBytes: complete ? totalBytes(item.files) : payload.downloadedBytes,
        };
      }),
    );
  });

  const handleDownload = async (item: CatalogItem) => {
    if (inFlightDownloads.current.has(item.id)) return;
    const bytes = totalBytes(item.files);

    if (!native) {
      setCatalog((curr) =>
        curr.map((m) =>
          m.id === item.id
            ? { ...m, status: "installed", progress: 100, installedBytes: bytes }
            : m,
        ),
      );
      pushToast(`${item.name} ready`, formatBytes(bytes), "success");
      return;
    }

    inFlightDownloads.current.add(item.id);
    setCatalog((curr) =>
      curr.map((m) => (m.id === item.id ? { ...m, status: "downloading", progress: 1 } : m)),
    );
    pushToast(`Downloading ${item.name}`, `${formatBytes(bytes)} · verified locally`, "accent");

    try {
      const reports = await downloadModel(item.id);
      inFlightDownloads.current.delete(item.id);
      await refreshHub();
      const verifiedBytes = reports?.reduce((sum, r) => sum + r.bytes, 0) ?? bytes;
      pushToast(`${item.name} installed`, `${formatBytes(verifiedBytes)} ready for use`, "success");
    } catch (error) {
      inFlightDownloads.current.delete(item.id);
      await refreshHub();
      pushToast(`${item.name} download failed`, formatHostError(error), "danger");
    }
  };

  const handleCancelDownload = async (item: CatalogItem) => {
    if (!native) return;
    try {
      await cancelModelDownload(item.id);
      inFlightDownloads.current.delete(item.id);
      await refreshHub();
      pushToast(`Paused ${item.name}`, "Partial download kept to resume later.", "default");
    } catch (error) {
      pushToast(`Could not cancel ${item.name}`, formatHostError(error), "danger");
    }
  };

  const handleVerify = async (item: CatalogItem) => {
    if (verifyingIds[item.id]) return;
    if (!native) {
      pushToast(`${item.name} verified`, "Preview model integrity is intact.", "success");
      return;
    }

    setVerifyingIds((curr) => ({ ...curr, [item.id]: true }));
    try {
      const report = await verifyModel(item.id);
      if (report?.valid) {
        pushToast(
          `${item.name} verified`,
          "Every local file matches its pinned SHA-256 checksum.",
          "success",
        );
      } else {
        const invalid = (report?.files ?? []).filter((file) => file.status !== "valid");
        const detail = invalid
          .map((file) => `${file.filename}: ${file.status.replaceAll("_", " ")}`)
          .join(", ");
        await refreshHub();
        pushToast(
          `${item.name} needs repair`,
          `${detail || "Local files did not pass verification"}. Damaged files were removed; download again to replace them.`,
          "danger",
        );
      }
    } catch (error) {
      pushToast(`Could not verify ${item.name}`, formatHostError(error), "danger");
    } finally {
      setVerifyingIds((curr) => ({ ...curr, [item.id]: false }));
    }
  };

  const handleDelete = async (item: CatalogItem) => {
    if (deletingIds[item.id]) return;
    if (!native) {
      setCatalog((curr) =>
        curr.map((m) =>
          m.id === item.id ? { ...m, status: "available", progress: 0, installedBytes: 0 } : m,
        ),
      );
      pushToast(`Removed ${item.name}`, "Preview state reset.", "default");
      return;
    }

    setDeletingIds((curr) => ({ ...curr, [item.id]: true }));
    try {
      const freed = await deleteModel(item.id);
      await refreshHub();
      pushToast(
        `Removed ${item.name}`,
        `Freed ${formatBytes(freed ?? totalBytes(item.files))} on disk.`,
        "default",
      );
    } catch (error) {
      pushToast(`Could not remove ${item.name}`, formatHostError(error), "danger");
    } finally {
      setDeletingIds((curr) => ({ ...curr, [item.id]: false }));
    }
  };

  const handleExportDiagnostics = async () => {
    if (!native || exportingDiag) return;
    setExportingDiag(true);
    try {
      const outcome = await exportDiagnostics();
      if (outcome) {
        pushToast(
          "Diagnostics exported",
          `${outcome.path} (${outcome.logLines} log entries)`,
          "success",
        );
      }
    } catch (error) {
      pushToast("Diagnostics export failed", formatHostError(error), "danger");
    } finally {
      setExportingDiag(false);
    }
  };

  const handleRunSystemCheck = async () => {
    if (!native || runningChecks) return;
    setRunningChecks(true);
    try {
      const result = await runSystemCheck();
      setSystemChecks(result ?? []);
      pushToast("System check complete", "Local readiness checks finished.", "success");
    } catch (error) {
      pushToast("System check failed", formatHostError(error), "danger");
    } finally {
      setRunningChecks(false);
    }
  };

  const handleProbeMicrophone = async () => {
    if (!native || testingMic) return;
    setTestingMic(true);
    setMicProbe(null);
    try {
      const outcome = await probeMicrophone(selectedMicrophone || null);
      if (outcome) {
        setMicProbe(outcome);
        pushToast(
          outcome.silent ? "Microphone opened silently" : "Microphone signal detected",
          outcome.silent
            ? "Audio frames arrived, but the input stayed very quiet. Check the selected input and gain."
            : `${outcome.deviceName} · peak ${Math.round(outcome.peakDbfs)} dBFS`,
          outcome.silent ? "accent" : "success",
        );
      }
    } catch (error) {
      pushToast("Microphone test failed", formatHostError(error), "danger");
    } finally {
      setTestingMic(false);
    }
  };

  const speechModels = useMemo(
    () =>
      catalog
        .filter((item) => !item.isSynthesis && !item.isSearch && !item.isOcr)
        .sort((a, b) => (DISPLAY_ORDER[a.id] ?? 99) - (DISPLAY_ORDER[b.id] ?? 99)),
    [catalog],
  );
  const ocrModels = useMemo(
    () =>
      catalog
        .filter((item) => item.isOcr)
        .sort((a, b) => (DISPLAY_ORDER[a.id] ?? 99) - (DISPLAY_ORDER[b.id] ?? 99)),
    [catalog],
  );
  const searchModels = useMemo(
    () =>
      catalog
        .filter((item) => item.isSearch)
        .sort((a, b) => (DISPLAY_ORDER[a.id] ?? 99) - (DISPLAY_ORDER[b.id] ?? 99)),
    [catalog],
  );
  const activeSearchModelId = useMemo(() => {
    const installed = searchModels.filter((item) => item.status === "installed");
    return (
      installed.find((item) => item.id === "multilingual-e5-small")?.id ?? installed[0]?.id ?? null
    );
  }, [searchModels]);
  const synthesisModels = useMemo(
    () =>
      catalog
        .filter((item) => item.isSynthesis && !item.cleanupOnly)
        .sort((a, b) => (DISPLAY_ORDER[a.id] ?? 99) - (DISPLAY_ORDER[b.id] ?? 99)),
    [catalog],
  );
  const legacySynthesisModels = useMemo(
    () =>
      catalog
        .filter(
          (item) =>
            item.isSynthesis &&
            item.cleanupOnly &&
            item.status === "installed",
        )
        .sort((a, b) => (DISPLAY_ORDER[a.id] ?? 99) - (DISPLAY_ORDER[b.id] ?? 99)),
    [catalog],
  );
  const installedCount = useMemo(
    () => catalog.filter((item) => item.status === "installed").length,
    [catalog],
  );
  const installedBytes = useMemo(
    () =>
      catalog.reduce(
        (sum, item) =>
          item.status === "installed" ? sum + (item.installedBytes || totalBytes(item.files)) : sum,
        0,
      ),
    [catalog],
  );

  const ramDisplay = hardware
    ? hardware.ramGb > 0
      ? `${hardware.ramGb} GB RAM`
      : "Local RAM"
    : `${DEMO_HARDWARE.ramGb} GB RAM`;
  const accelDisplay = hardware ? hardware.accelerator : "Local accelerator";
  const gpuAccelerationAvailable = Boolean(
    hardware &&
      (hardware.metal || (hardware.gpuBackend === "vulkan" && hardware.vulkan)),
  );
  const gpuOptionLabel = gpuAccelerationAvailable
    ? "Prefer GPU"
    : hardware?.gpuBackend === "vulkan"
      ? "Vulkan runtime unavailable"
      : "GPU unavailable in this build";
  const gpuDiagnostics = hardware?.metal
    ? "Metal GPU acceleration is available in this build."
    : hardware?.gpuBackend === "vulkan"
      ? hardware.gpuName
        ? `${hardware.gpuName} detected · Vulkan runtime ${hardware.vulkan ? "available" : "not detected"} · GPU inference ${hardware.vulkan ? "available" : "unavailable"}`
        : `Vulkan runtime ${hardware.vulkan ? "available" : "not detected"}`
      : "No supported GPU runtime was detected for acceleration.";

  return (
    <AppShell rightMode="none">
      <div className="mx-auto w-full max-w-[1040px] px-5 pb-16 pt-8 sm:px-8 lg:pt-10">
        {/* Clean Glass Header */}
        <header className="flex flex-wrap items-start justify-between gap-4">
          <div>
            <div className="flex items-center gap-2">
              <Pill tone="accent" icon={<ShieldCheck className="size-3" />}>
                100% On-Device AI
              </Pill>
              <span className="tabular text-xs text-text-muted">
                {installedCount} of {catalog.length} installed · {formatBytes(installedBytes)}
              </span>
            </div>
            <h1 className="mt-2.5 text-[28px] font-semibold tracking-[-0.035em] text-text-primary sm:text-[32px]">
              AI Models
            </h1>
            <p className="mt-1.5 max-w-[540px] text-[13.5px] leading-6 text-text-muted">
              Download once to transcribe audio, search meetings, generate summaries, and chat
              completely offline.
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <span className="glass-subtle hidden items-center gap-2 rounded-xl px-3 py-1.5 text-xs text-text-muted sm:inline-flex">
              <Cpu className="size-3.5 text-accent-primary" aria-hidden="true" />
              <span className="font-medium text-text-primary">{accelDisplay}</span>
              <span className="opacity-40">·</span>
              <span>{ramDisplay}</span>
            </span>
            <select
              aria-label="AI acceleration mode"
              value={accelerationMode}
              onChange={(event) =>
                void handleAccelerationMode(event.target.value as "auto" | "cpu" | "gpu")
              }
              className="glass-input h-8 px-2 text-xs text-text-primary outline-none focus:border-accent-primary/50"
            >
              <option value="auto">Auto acceleration</option>
              <option value="gpu" disabled={!gpuAccelerationAvailable}>
                {gpuOptionLabel}
              </option>
              <option value="cpu">Use CPU</option>
            </select>
            <Button
              variant="secondary"
              size="sm"
              leading={<RefreshCw className="size-3.5" />}
              onClick={() => {
                void refreshHub().then(() => {
                  pushToast("Models refreshed", "Synced with local model folder.", "success");
                });
              }}
            >
              Refresh
            </Button>
          </div>
        </header>

        {/* Section 1: Speech Recognition */}
        <section aria-labelledby="speech-models-heading" className="mt-8">
          <div className="mb-3.5 flex items-center justify-between">
            <div>
              <h2
                id="speech-models-heading"
                className="flex items-center gap-2 text-[15px] font-semibold tracking-[-0.01em] text-text-primary"
              >
                <AudioLines className="size-4 text-accent-primary" aria-hidden="true" />
                Voice Recognition
              </h2>
              <p className="mt-0.5 text-xs text-text-muted">
                Converts live microphone and system audio into timestamped transcripts.
              </p>
            </div>
          </div>

          <div className="grid gap-4 sm:grid-cols-2">
            {speechModels.map((model) => (
              <GlassModelCard
                key={model.id}
                model={model}
                selected={selectedAsrModelId === model.id}
                busyDelete={Boolean(deletingIds[model.id])}
                busyVerify={Boolean(verifyingIds[model.id])}
                onDownload={() => void handleDownload(model)}
                onCancel={() => void handleCancelDownload(model)}
                onDelete={() => void handleDelete(model)}
                onVerify={() => void handleVerify(model)}
                onPrefer={() => {
                  setSelectedAsrModel(model.id);
                  pushToast(
                    `${model.name} set as active voice model`,
                    "Will be used for new recordings and transcriptions.",
                    "accent",
                  );
                }}
              />
            ))}
          </div>
        </section>

        {ocrModels.length > 0 && (
          <section aria-labelledby="ocr-models-heading" className="mt-8">
            <div className="mb-3.5">
              <h2
                id="ocr-models-heading"
                className="flex items-center gap-2 text-[15px] font-semibold tracking-[-0.01em] text-text-primary"
              >
                <FileJson className="size-4 text-accent-primary" aria-hidden="true" />
                Slide OCR
              </h2>
              <p className="mt-0.5 text-xs text-text-muted">
                Extracts text from meeting-window screenshots so slides become searchable evidence.
              </p>
            </div>
            <div className="grid gap-4 sm:grid-cols-2">
              {ocrModels.map((model) => (
                <GlassModelCard
                  key={model.id}
                  model={model}
                  selected={false}
                  busyDelete={Boolean(deletingIds[model.id])}
                  busyVerify={Boolean(verifyingIds[model.id])}
                  onDownload={() => void handleDownload(model)}
                  onCancel={() => void handleCancelDownload(model)}
                  onDelete={() => void handleDelete(model)}
                  onVerify={() => void handleVerify(model)}
                  onPrefer={() => undefined}
                  canPrefer={false}
                />
              ))}
            </div>
          </section>
        )}

        {/* Section 3: Meeting summary */}
        <section aria-labelledby="synthesis-models-heading" className="mt-8">
          <div className="mb-3.5 flex items-center justify-between">
            <div>
              <h2
                id="synthesis-models-heading"
                className="flex items-center gap-2 text-[15px] font-semibold tracking-[-0.01em] text-text-primary"
              >
                <Sparkles className="size-4 text-accent-secondary" aria-hidden="true" />
                Summaries, Chat &amp; Action Items
              </h2>
              <p className="mt-0.5 text-xs text-text-muted">
                Powers summaries, action items, and conversational transcript Q&A.
              </p>
            </div>
          </div>

          <div className="grid gap-4 sm:grid-cols-2">
            {synthesisModels.map((model) => (
              <GlassModelCard
                key={model.id}
                model={model}
                selected={selectedModelId === model.id}
                busyDelete={Boolean(deletingIds[model.id])}
                busyVerify={Boolean(verifyingIds[model.id])}
                onDownload={() => void handleDownload(model)}
                onCancel={() => void handleCancelDownload(model)}
                onDelete={() => void handleDelete(model)}
                onVerify={() => void handleVerify(model)}
                onPrefer={() => {
                  setSelectedModel(model.id);
                  pushToast(
                    `${model.name} set as active summary model`,
                    "Will be used for new meeting syntheses.",
                    "accent",
                  );
                }}
              />
            ))}
          </div>
          {legacySynthesisModels.length > 0 && (
            <div className="mt-6 border-t border-[var(--glass-border)] pt-4">
              <h3 className="text-xs font-semibold uppercase tracking-[0.12em] text-text-muted">
                Legacy cleanup
              </h3>
              <p className="mt-1 text-xs text-text-muted">
                Previously downloaded GGUF models are kept here only so they can be verified or removed.
              </p>
              <div className="mt-3 grid gap-4 sm:grid-cols-2">
                {legacySynthesisModels.map((model) => (
                  <GlassModelCard
                    key={model.id}
                    model={model}
                    selected={selectedModelId === model.id}
                    busyDelete={Boolean(deletingIds[model.id])}
                    busyVerify={Boolean(verifyingIds[model.id])}
                    onDownload={() => void handleDownload(model)}
                    onCancel={() => void handleCancelDownload(model)}
                    onDelete={() => void handleDelete(model)}
                    onVerify={() => void handleVerify(model)}
                    onPrefer={() => undefined}
                    canPrefer={false}
                  />
                ))}
              </div>
            </div>
          )}

        </section>

        {/* Section 3: Semantic search */}
        <section aria-labelledby="search-models-heading" className="mt-8">
          <div className="mb-3.5 flex items-center justify-between">
            <div>
              <h2
                id="search-models-heading"
                className="flex items-center gap-2 text-[15px] font-semibold tracking-[-0.01em] text-text-primary"
              >
                <Search className="size-4 text-accent-primary" aria-hidden="true" />
                Semantic Search
              </h2>
              <p className="mt-0.5 text-xs text-text-muted">
                Finds related meeting content when the exact words do not match.
              </p>
            </div>
          </div>

          <div className="grid gap-4 sm:grid-cols-2">
            {searchModels.map((model) => (
              <GlassModelCard
                key={model.id}
                model={model}
                selected={activeSearchModelId === model.id}
                busyDelete={Boolean(deletingIds[model.id])}
                busyVerify={Boolean(verifyingIds[model.id])}
                canPrefer={false}
                onDownload={() => void handleDownload(model)}
                onCancel={() => void handleCancelDownload(model)}
                onDelete={() => void handleDelete(model)}
                onVerify={() => void handleVerify(model)}
                onPrefer={() => {}}
              />
            ))}
          </div>
        </section>

        {/* Collapsible Advanced & Storage Drawer */}
        <details className="panel group mt-8 overflow-hidden">
          <summary className="flex cursor-pointer list-none items-center justify-between gap-3 px-5 py-3.5 text-xs font-medium text-text-muted transition hover:text-text-primary">
            <span className="flex items-center gap-2">
              <HardDrive className="size-3.5 text-accent-primary" aria-hidden="true" />
              <span>Storage location &amp; system diagnostics</span>
              <span className="tabular text-text-muted/70">
                ({formatBytes(installedBytes)}
                {availableBytes !== null ? ` · ${formatBytes(availableBytes)} free` : ""})
              </span>
            </span>
            <ChevronDown
              className="size-4 transition-transform duration-200 group-open:rotate-180"
              aria-hidden="true"
            />
          </summary>
          <div className="flex flex-wrap items-center justify-between gap-4 border-t border-[var(--glass-border)] bg-[var(--glass-surface-subtle)] px-5 py-4 text-xs">
            <div className="min-w-0 flex-1">
              <p className="flex items-center gap-1.5 font-medium text-text-primary">
                <FolderOpen className="size-3.5 text-text-muted" aria-hidden="true" />
                Local model directory
              </p>
              <p className="mt-1 truncate font-mono text-[11px] text-text-muted">{modelsDir}</p>
              <p className="mt-2 text-[11px] leading-5 text-text-muted">{gpuDiagnostics}</p>
            </div>
            {native && (
              <Button
                variant="outline"
                size="sm"
                leading={
                  exportingDiag ? (
                    <Loader2 className="size-3.5 animate-spin" />
                  ) : (
                    <FileJson className="size-3.5" />
                  )
                }
                disabled={exportingDiag}
                onClick={() => void handleExportDiagnostics()}
              >
                Export diagnostics
              </Button>
            )}
          </div>
          {native && (
            <div className="border-t border-[var(--glass-border)] px-5 py-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <p className="text-xs font-medium text-text-primary">System check</p>
                  <p className="mt-1 text-[11px] text-text-muted">
                    Validate local storage, devices, capture support, and microphone input without
                    saving meeting content.
                  </p>
                </div>
                <div className="flex flex-wrap gap-2">
                  <Button
                    variant="outline"
                    size="sm"
                    leading={
                      runningChecks ? (
                        <Loader2 className="size-3.5 animate-spin" />
                      ) : (
                        <ShieldCheck className="size-3.5" />
                      )
                    }
                    disabled={runningChecks}
                    onClick={() => void handleRunSystemCheck()}
                  >
                    Run checks
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    leading={
                      testingMic ? (
                        <Loader2 className="size-3.5 animate-spin" />
                      ) : (
                        <Mic className="size-3.5" />
                      )
                    }
                    disabled={testingMic}
                    onClick={() => void handleProbeMicrophone()}
                  >
                    Test microphone
                  </Button>
                </div>
              </div>
              {micProbe && (
                <div className="glass-subtle mt-3 rounded-xl px-3 py-2 text-[11px] text-text-muted">
                  Microphone: {micProbe.deviceName} · {micProbe.durationMs} ms · peak{" "}
                  {Math.round(micProbe.peakDbfs)} dBFS
                  {micProbe.silent ? " · input very quiet" : " · signal detected"}
                </div>
              )}
              {systemChecks.length > 0 && (
                <div className="mt-3 grid gap-2 sm:grid-cols-2">
                  {systemChecks.map((item) => (
                    <div key={item.id} className="glass-subtle rounded-xl px-3 py-2.5">
                      <div className="flex items-center gap-2 text-xs font-medium text-text-primary">
                        {item.status === "pass" ? (
                          <Check className="size-3.5 text-accent-primary" aria-hidden="true" />
                        ) : (
                          <AlertTriangle
                            className={cn(
                              "size-3.5",
                              item.status === "fail" ? "text-red-400" : "text-amber-400",
                            )}
                            aria-hidden="true"
                          />
                        )}
                        {item.label}
                      </div>
                      <p className="mt-1.5 text-[11px] leading-5 text-text-muted">{item.detail}</p>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
          {native && (
            <div className="border-t border-[var(--glass-border)] px-5 py-4">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div className="max-w-xl">
                  <p className="text-xs font-medium text-text-primary">Encrypted vault backup</p>
                  <p className="mt-1 text-[11px] leading-5 text-text-muted">
                    Back up meetings, transcripts, notes, slides, and audio with a passphrase. Model
                    files are not included because they can be downloaded again. Copy the .age file
                    somewhere safe before moving devices. Restore is staged safely and finishes
                    after restart.
                  </p>
                </div>
                {restoreStaged && (
                  <Button
                    variant="primary"
                    size="sm"
                    leading={<RefreshCw className="size-3.5" />}
                    onClick={() => void restartApp()}
                  >
                    Restart to finish restore
                  </Button>
                )}
              </div>
              <div className="mt-3 flex flex-wrap gap-2">
                <input
                  type="password"
                  value={backupPassphrase}
                  onChange={(event) => setBackupPassphrase(event.target.value)}
                  placeholder="Backup passphrase, 12+ characters"
                  autoComplete="new-password"
                  className="glass-input h-9 min-w-64 flex-1 px-3 text-xs text-text-primary outline-none focus:border-accent-primary/50"
                />
                <Button
                  variant="outline"
                  size="sm"
                  leading={
                    creatingBackup ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <ShieldCheck className="size-3.5" />
                    )
                  }
                  disabled={creatingBackup || backupPassphrase.length < 12}
                  onClick={() => void handleCreateBackup()}
                >
                  Create backup
                </Button>
                {!mobileHost && (
                  <Button
                    variant="outline"
                    size="sm"
                    leading={<FolderOpen className="size-3.5" />}
                    onClick={() => void handleOpenBackups()}
                  >
                    Open backups
                  </Button>
                )}
              </div>
              {backups.length > 0 && (
                <div className="mt-3 space-y-2">
                  {backups.map((backup) => (
                    <div
                      key={backup.filename}
                      className="glass-subtle flex flex-wrap items-center justify-between gap-2 rounded-xl px-3 py-2"
                    >
                      <div className="min-w-0">
                        <p className="truncate text-xs font-medium text-text-primary">
                          {backup.filename}
                        </p>
                        <p className="mt-0.5 text-[11px] text-text-muted">
                          {formatBytes(backup.bytes)}
                          {backup.modifiedAtMs
                            ? ` · ${new Date(backup.modifiedAtMs).toLocaleString()}`
                            : ""}
                        </p>
                      </div>
                      {confirmingRestore === backup.filename ? (
                        <div className="flex items-center gap-1.5">
                          <Button
                            variant="primary"
                            size="sm"
                            leading={
                              restoringBackup === backup.filename ? (
                                <Loader2 className="size-3.5 animate-spin" />
                              ) : (
                                <RefreshCw className="size-3.5" />
                              )
                            }
                            disabled={restoringBackup !== null || backupPassphrase.length < 12}
                            onClick={() => void performRestoreBackup(backup.filename)}
                          >
                            Confirm restore
                          </Button>
                          <Button
                            variant="outline"
                            size="sm"
                            disabled={restoringBackup !== null}
                            onClick={() => setConfirmingRestore(null)}
                          >
                            Cancel
                          </Button>
                        </div>
                      ) : (
                        <Button
                          variant="outline"
                          size="sm"
                          leading={<RefreshCw className="size-3.5" />}
                          disabled={restoringBackup !== null || backupPassphrase.length < 12}
                          onClick={() => handleRestoreBackup(backup.filename)}
                        >
                          Restore
                        </Button>
                      )}
                      {confirmingBackupDelete === backup.filename ? (
                        <div className="flex items-center gap-1.5">
                          <Button
                            variant="danger"
                            size="sm"
                            leading={
                              deletingBackup === backup.filename ? (
                                <Loader2 className="size-3.5 animate-spin" />
                              ) : (
                                <Trash2 className="size-3.5" />
                              )
                            }
                            disabled={deletingBackup !== null}
                            onClick={() => void performDeleteBackup(backup.filename)}
                          >
                            Confirm delete
                          </Button>
                          <Button
                            variant="outline"
                            size="sm"
                            disabled={deletingBackup !== null}
                            onClick={() => setConfirmingBackupDelete(null)}
                          >
                            Cancel
                          </Button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          aria-label={`Delete ${backup.filename}`}
                          title="Delete encrypted backup"
                          disabled={deletingBackup !== null}
                          onClick={() => handleDeleteBackup(backup.filename)}
                          className="flex size-8 items-center justify-center rounded-xl border border-transparent text-text-muted transition hover:border-recording-pulse/30 hover:bg-recording-pulse/10 hover:text-recording-pulse disabled:opacity-40"
                        >
                          {deletingBackup === backup.filename ? (
                            <Loader2 className="size-3.5 animate-spin" aria-hidden="true" />
                          ) : (
                            <Trash2 className="size-3.5" aria-hidden="true" />
                          )}
                        </button>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </details>
      </div>
    </AppShell>
  );
}
