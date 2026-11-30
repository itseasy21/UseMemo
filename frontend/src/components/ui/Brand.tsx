"use client";

import { useBrand } from "@/components/providers/BrandProvider";
import { cn } from "@/lib/utils";

/** Dynamic brand mark driven by `--brand-*` CSS tokens and runtime manifest. */
export function BrandMark({ className }: { className?: string }) {
  const brand = useBrand();
  return (
    <svg
      viewBox="0 0 48 48"
      role="img"
      aria-label={`${brand.productName} mark`}
      className={cn("size-8 shrink-0", className)}
    >
      <defs>
        <linearGradient id="usememo-mark" x1="7" y1="6" x2="41" y2="43">
          <stop stopColor="var(--brand-accent-primary)" />
          <stop offset="1" stopColor="var(--brand-accent-secondary)" />
        </linearGradient>
      </defs>
      <rect x="2" y="2" width="44" height="44" rx="14" fill="#071018" />
      <rect
        x="2"
        y="2"
        width="44"
        height="44"
        rx="14"
        fill="url(#usememo-mark)"
        fillOpacity=".09"
      />
      <rect
        x="2.75"
        y="2.75"
        width="42.5"
        height="42.5"
        rx="13.25"
        fill="none"
        stroke="#ffffff"
        strokeOpacity=".08"
      />
      <path
        d="M13.5 32V16.5l7.6 9.5 4.7-7.1 4.7 7.1 7.5-9.5V32"
        fill="none"
        stroke="url(#usememo-mark)"
        strokeWidth="4.3"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M13.5 16.5l7.6 9.5 4.7-7.1 4.7 7.1 7.5-9.5"
        fill="none"
        stroke="#ffffff"
        strokeOpacity=".24"
        strokeWidth="1.1"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx="38" cy="32" r="2.15" fill="var(--brand-accent-secondary)" />
      <circle cx="38" cy="32" r=".72" fill="#ffffff" />
    </svg>
  );
}

export function Wordmark({
  collapsed = false,
  showTagline = true,
  className,
}: {
  collapsed?: boolean;
  showTagline?: boolean;
  className?: string;
}) {
  const brand = useBrand();
  return (
    <span className={cn("flex min-w-0 items-center gap-2.5", className)}>
      <BrandMark className="size-9" />
      {!collapsed && (
        <span className="min-w-0">
          <span className="block truncate text-[15px] font-semibold tracking-[-0.035em] text-text-primary">
            {brand.productName}
          </span>
          {showTagline ? (
            <span className="mt-0.5 block truncate text-[9px] font-semibold uppercase tracking-[0.18em] text-text-muted">
              {brand.tagline}
            </span>
          ) : null}
        </span>
      )}
    </span>
  );
}
