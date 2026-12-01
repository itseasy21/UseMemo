import type { Metadata, Viewport } from "next";

import { BrandProvider } from "@/components/providers/BrandProvider";
import { ThemeProvider } from "@/components/providers/ThemeProvider";
import { GlobalOverlays } from "@/components/shell/GlobalOverlays";
import { BRAND, DEFAULT_THEME_MODE } from "@/generated/brand";

import "./globals.css";

export const metadata: Metadata = {
  title: {
    default: BRAND.productName,
    template: `%s · ${BRAND.productName}`,
  },
  description: BRAND.tagline,
  applicationName: BRAND.productName,
  authors: [{ name: BRAND.companyName }],
  robots: { index: false, follow: false },
};

export const viewport: Viewport = {
  width: "device-width",
  initialScale: 1,
  viewportFit: "cover",
  colorScheme: "light dark",
  themeColor: BRAND.theme.tokens[BRAND.theme.defaultMode].bgPrimary,
};

export default function RootLayout({ children }: Readonly<{ children: React.ReactNode }>) {
  return (
    <html
      lang="en"
      className={DEFAULT_THEME_MODE === "dark" ? "dark" : undefined}
      suppressHydrationWarning
    >
      <body>
        <ThemeProvider>
          <BrandProvider>
            {children}
            <GlobalOverlays />
          </BrandProvider>
        </ThemeProvider>
      </body>
    </html>
  );
}
