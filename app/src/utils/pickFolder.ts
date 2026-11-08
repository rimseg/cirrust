import { invoke } from "@tauri-apps/api/core";

/**
 * Let the user choose a local folder with the desktop's own picker (see
 * `picker.rs`). Resolves to `null` when they cancel.
 */
export function pickFolder(title?: string): Promise<string | null> {
  return invoke<string | null>("pick_folder", { title });
}
