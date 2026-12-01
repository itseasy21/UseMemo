import type { Metadata } from "next";

import { ModelManager } from "@/components/models/ModelManager";

export const metadata: Metadata = { title: "AI Models" };

export default function ModelsPage() {
  return <ModelManager />;
}
