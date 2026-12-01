"use client";

import { useEffect, useState } from "react";

import { isMobileHostPlatform } from "@/lib/platform";

export function useMobileHostPlatform(): boolean {
  const [mobileHost, setMobileHost] = useState(false);

  useEffect(() => {
    setMobileHost(isMobileHostPlatform());
  }, []);

  return mobileHost;
}
