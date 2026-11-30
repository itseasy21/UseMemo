"use client";

import { useCallback, useEffect, useState } from "react";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import {
  ChevronDown,
  ChevronRight,
  FolderPlus,
  Hash,
  House,
  ShieldCheck,
  Sparkles,
  Star,
  Trash2,
  X,
} from "lucide-react";

import { CallDetectionToggle } from "@/components/shell/CallDetectionToggle";
import { Avatar } from "@/components/ui/Avatar";
import { Button } from "@/components/ui/Button";
import { BRAND } from "@/generated/brand";
import { useMeetingChanged } from "@/hooks/use-host-event";
import { MEETINGS } from "@/lib/demo-data";
import { createFolder, deleteFolder, listFolders, type FolderRecord } from "@/lib/host";
import { isImeComposing } from "@/lib/ime";
import { localDeviceNoun } from "@/lib/platform";
import { formatHostError, isTauri } from "@/lib/tauri";
import { cn } from "@/lib/utils";
import { useWorkspaceStore } from "@/stores/workspace";

export function SidebarSheetContent({ onClose }: { onClose?: () => void }) {
  const router = useRouter();
  const pathname = usePathname();
  const collapsed = useWorkspaceStore((state) => state.sidebarCollapsed) && !onClose;
  const activeFolderFilter = useWorkspaceStore((state) => state.activeFolderFilter);
  const setActiveFolderFilter = useWorkspaceStore((state) => state.setActiveFolderFilter);
  const pushToast = useWorkspaceStore((state) => state.pushToast);

  const [deviceNoun, setDeviceNoun] = useState("this device");
  const [folders, setFolders] = useState<FolderRecord[]>([]);
  const [foldersExpanded, setFoldersExpanded] = useState(true);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [folderDraft, setFolderDraft] = useState("");

  const loadFolders = useCallback(async () => {
    if (!isTauri()) {
      setFolders(
        Array.from(new Set(MEETINGS.map((meeting) => meeting.folder))).map((name) => ({
          id: `demo-folder-${name.toLowerCase()}`,
          name,
          parentId: null,
          createdAt: Date.now(),
        })),
      );
      return;
    }
    const rows = await listFolders();
    if (rows) setFolders(rows);
  }, []);

  useEffect(() => {
    setDeviceNoun(localDeviceNoun());
    void loadFolders();
  }, [loadFolders]);

  useMeetingChanged(() => {
    void loadFolders();
  });

  const handleCreateFolder = async () => {
    const trimmed = folderDraft.trim();
    if (!trimmed) return;
    if (!isTauri()) {
      setFolders((current) => [
        ...current,
        { id: `demo-${Date.now()}`, name: trimmed, parentId: null, createdAt: Date.now() },
      ]);
      setFolderDraft("");
      setCreatingFolder(false);
      return;
    }
    try {
      const created = await createFolder(trimmed);
      if (created) {
        setFolders((current) => [...current, created]);
        setActiveFolderFilter(created.id);
        setFolderDraft("");
        setCreatingFolder(false);
        pushToast("Folder created", created.name, "success");
      }
    } catch (error) {
      pushToast("Could not create folder", formatHostError(error), "danger");
    }
  };

  const handleDeleteFolder = async (folder: FolderRecord) => {
    if (!isTauri()) {
      setFolders((current) => current.filter((item) => item.id !== folder.id));
      if (activeFolderFilter === folder.id) setActiveFolderFilter("all");
      return;
    }
    try {
      await deleteFolder(folder.id);
      if (activeFolderFilter === folder.id) setActiveFolderFilter("all");
      await loadFolders();
      pushToast("Folder removed", `Memos in "${folder.name}" were kept in your vault.`, "default");
    } catch (error) {
      pushToast("Could not remove folder", formatHostError(error), "danger");
    }
  };

  const isHome = pathname === "/";
  const isModels = Boolean(pathname?.startsWith("/models"));

  const selectFolderAndGoHome = (folderId: string) => {
    setActiveFolderFilter(folderId);
    onClose?.();
    if (!isHome) router.push("/");
  };

  const navItemClass = (active: boolean) =>
    cn(
      "group flex h-10 w-full items-center gap-3 rounded-xl px-3 text-[13px] font-medium transition",
      active
        ? "bg-[linear-gradient(135deg,var(--brand-accent-primary),var(--brand-accent-secondary))] text-white shadow-[0_12px_28px_-16px_color-mix(in_oklab,var(--brand-accent-primary)_80%,transparent)]"
        : "text-text-muted hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary",
      collapsed && "justify-center px-0",
    );

  return (
    <div className="flex h-full flex-col">
      <div className={cn("shrink-0 px-4 pb-3 pt-5", collapsed && "px-2")}>
        {collapsed ? (
          <div className="flex justify-center">
            <Avatar name={BRAND.productName} tone="accent" size="sm" />
          </div>
        ) : (
          <div className="flex items-center justify-between gap-2.5 px-1">
            <div className="flex min-w-0 items-center gap-2.5">
              <Avatar name={BRAND.productName} tone="accent" size="sm" />
              <div className="min-w-0">
                <p className="truncate text-[13px] font-semibold text-text-primary">Vault</p>
                <p className="truncate text-[10px] uppercase tracking-[0.1em] text-text-muted">
                  Private on {deviceNoun}
                </p>
              </div>
            </div>
            {onClose && (
              <button
                type="button"
                onClick={onClose}
                aria-label="Close navigation menu"
                className="flex size-7 items-center justify-center rounded-lg text-text-muted hover:text-text-primary"
              >
                <X className="size-4" aria-hidden="true" />
              </button>
            )}
          </div>
        )}
      </div>

      <nav
        className={cn("min-h-0 flex-1 overflow-y-auto px-3", collapsed && "px-2")}
        aria-label="Primary"
      >
        <div className="space-y-1">
          <button
            type="button"
            onClick={() => selectFolderAndGoHome("all")}
            title={collapsed ? "Meetings" : undefined}
            className={navItemClass(isHome && activeFolderFilter === "all")}
          >
            <House aria-hidden="true" className="size-4 shrink-0" />
            {!collapsed && <span className="truncate">Meetings</span>}
          </button>

          <Link
            href="/models/"
            onClick={onClose}
            aria-current={isModels ? "page" : undefined}
            title={collapsed ? "AI models" : undefined}
            className={navItemClass(isModels)}
          >
            <Sparkles aria-hidden="true" className="size-4 shrink-0" />
            {!collapsed && <span className="truncate">AI models</span>}
          </Link>
        </div>

        {!collapsed && (
          <div className="mt-7">
            <div className="flex items-center justify-between px-2 pb-1.5">
              <button
                type="button"
                onClick={() => setFoldersExpanded((previous) => !previous)}
                className="flex items-center gap-1 text-[10px] font-semibold uppercase tracking-[0.16em] text-text-muted/70 transition hover:text-text-primary"
              >
                {foldersExpanded ? (
                  <ChevronDown className="size-3" aria-hidden="true" />
                ) : (
                  <ChevronRight className="size-3" aria-hidden="true" />
                )}
                <span>Folders</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setFoldersExpanded(true);
                  setCreatingFolder((previous) => !previous);
                }}
                aria-label="New folder"
                title="Create folder"
                className="flex size-5 items-center justify-center rounded text-text-muted transition hover:text-text-primary"
              >
                <FolderPlus className="size-3.5" aria-hidden="true" />
              </button>
            </div>

            {foldersExpanded && (
              <div className="space-y-0.5">
                <button
                  type="button"
                  onClick={() => selectFolderAndGoHome("starred")}
                  className={cn(
                    "flex h-8 w-full items-center gap-2.5 rounded-lg px-3 text-xs font-medium transition",
                    isHome && activeFolderFilter === "starred"
                      ? "bg-accent-primary/10 text-accent-primary"
                      : "text-text-muted hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary",
                  )}
                >
                  <Star className="size-3.5 shrink-0 text-amber-400" aria-hidden="true" />
                  <span className="truncate">Starred</span>
                </button>

                {folders.map((folder) => {
                  const selected = isHome && activeFolderFilter === folder.id;
                  return (
                    <div
                      key={folder.id}
                      className={cn(
                        "group flex h-8 items-center justify-between rounded-lg px-3 text-xs font-medium transition",
                        selected
                          ? "bg-accent-primary/10 text-accent-primary"
                          : "text-text-muted hover:bg-[var(--glass-surface-subtle)] hover:text-text-primary",
                      )}
                    >
                      <button
                        type="button"
                        onClick={() => selectFolderAndGoHome(folder.id)}
                        className="flex min-w-0 flex-1 items-center gap-2.5 text-left"
                      >
                        <Hash className="size-3.5 shrink-0 opacity-70" aria-hidden="true" />
                        <span className="truncate">{folder.name}</span>
                      </button>
                      {isTauri() && (
                        <button
                          type="button"
                          onClick={() => void handleDeleteFolder(folder)}
                          aria-label={`Delete folder ${folder.name}`}
                          className="opacity-0 transition group-hover:opacity-100 hover:text-recording-pulse"
                        >
                          <Trash2 className="size-3" aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  );
                })}

                {creatingFolder && (
                  <div className="mt-1.5 space-y-1.5 px-1">
                    <input
                      value={folderDraft}
                      onChange={(event) => setFolderDraft(event.target.value)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter") {
                          event.preventDefault();
                          if (isImeComposing(event)) return;
                          void handleCreateFolder();
                        } else if (event.key === "Escape") {
                          setCreatingFolder(false);
                        }
                      }}
                      placeholder="Folder name…"
                      aria-label="New folder name"
                      autoFocus
                      className="glass-input h-7 w-full px-2.5 text-xs text-text-primary outline-none"
                    />
                    <div className="flex justify-end gap-1">
                      <Button variant="ghost" size="xs" onClick={() => setCreatingFolder(false)}>
                        Cancel
                      </Button>
                      <Button variant="primary" size="xs" onClick={() => void handleCreateFolder()}>
                        Add
                      </Button>
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </nav>

      <div className={cn("shrink-0 p-3", collapsed && "p-2")}>
        {collapsed ? (
          <div className="flex justify-center text-accent-primary" title="Private local vault">
            <ShieldCheck className="size-4" aria-hidden="true" />
          </div>
        ) : (
          <div className="rounded-2xl border border-[var(--glass-border)] px-3 py-3">
            <div className="flex items-center gap-2 text-xs font-medium text-text-primary">
              <ShieldCheck className="size-3.5 text-accent-primary" aria-hidden="true" />
              Local only
            </div>
            <p className="mt-1 text-[11px] leading-4 text-text-muted">
              Audio, transcripts, and AI stay on this device.
            </p>
            <CallDetectionToggle />
          </div>
        )}
      </div>
    </div>
  );
}

export function Sidebar() {
  const collapsed = useWorkspaceStore((state) => state.sidebarCollapsed);

  return (
    <aside
      aria-label="Workspace navigation"
      className={cn(
        "relative z-20 hidden h-full shrink-0 flex-col border-r border-[var(--glass-border)] bg-[var(--shell-sidebar)] transition-[width] duration-200 ease-out md:flex",
        collapsed ? "w-[68px]" : "w-[232px]",
      )}
    >
      <SidebarSheetContent />
    </aside>
  );
}
