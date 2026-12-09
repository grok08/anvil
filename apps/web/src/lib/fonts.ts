export const FONT_ROLES = ["interface", "code"] as const;
export type FontRole = (typeof FONT_ROLES)[number];
type FontPreset = "default" | "system" | "openmono" | "jetbrains";

export type FontChoice =
  | { source: "preset"; preset: FontPreset }
  | { source: "installed"; family: string }
  | { source: "file"; file: File };

export type FontChoices = Record<FontRole, FontChoice>;

export const DEFAULT_FONT_CHOICES: FontChoices = {
  interface: { source: "preset", preset: "default" },
  code: { source: "preset", preset: "default" },
};

export const FONT_PRESETS: Record<FontRole, ReadonlyArray<{
  value: FontPreset;
  label: string;
}>> = {
  interface: [
    { value: "default", label: "Segoe UI Variable Text (default)" },
    { value: "system", label: "System font" },
    { value: "openmono", label: "OpenMono" },
    { value: "jetbrains", label: "JetBrains Mono" },
  ],
  code: [
    { value: "default", label: "OpenMono (default)" },
    { value: "jetbrains", label: "JetBrains Mono" },
    { value: "system", label: "System monospace" },
  ],
};

interface StoredFont {
  role: FontRole;
  choice: FontChoice;
}

const STORE_NAME = "fonts";

async function accessFonts<T>(
  mode: IDBTransactionMode,
  operation: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  const database = await new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open("anvil-appearance", 1);
    request.onupgradeneeded = () => {
      request.result.createObjectStore(STORE_NAME, { keyPath: "role" });
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });

  try {
    return await new Promise<T>((resolve, reject) => {
      const transaction = database.transaction(STORE_NAME, mode);
      const request = operation(transaction.objectStore(STORE_NAME));
      transaction.oncomplete = () => resolve(request.result);
      transaction.onabort = () => reject(transaction.error);
    });
  } finally {
    database.close();
  }
}

export async function readFontChoices(): Promise<FontChoices> {
  const entries: StoredFont[] = await accessFonts("readonly", (store) => store.getAll());
  const choices = { ...DEFAULT_FONT_CHOICES };
  for (const { role, choice } of entries) {
    if (FONT_ROLES.includes(role)) choices[role] = choice;
  }
  return choices;
}

export async function saveFontChoice(role: FontRole, choice: FontChoice): Promise<void> {
  await accessFonts("readwrite", (store) => store.put({ role, choice } satisfies StoredFont));
}

interface PreparedFont {
  family: string | null;
  face?: FontFace;
}

export async function prepareFont(role: FontRole, choice: FontChoice): Promise<PreparedFont> {
  if (choice.source === "preset") {
    switch (choice.preset) {
      case "default": return { family: null };
      case "system": return { family: role === "interface" ? "system-ui" : "ui-monospace, monospace" };
      case "openmono": return { family: '"OpenMono"' };
      case "jetbrains": return { family: '"JetBrains Mono"' };
    }
  }

  if (choice.source === "installed") {
    const name = choice.family.trim();
    if (!name) throw new Error("Enter the name of an installed font.");
    // Treat the name as one literal CSS family, even if it contains punctuation.
    return { family: `"${CSS.escape(name)}"` };
  }

  const family = `Anvil imported ${role}`;
  try {
    const face = await new FontFace(family, await choice.file.arrayBuffer()).load();
    return { family: `"${family}"`, face };
  } catch {
    throw new Error("This file could not be loaded as a font. Try a WOFF2, WOFF, TTF, or OTF file.");
  }
}

export function applyFont(role: FontRole, prepared: PreparedFont, previousFace?: FontFace): void {
  if (previousFace) document.fonts.delete(previousFace);
  if (prepared.face) document.fonts.add(prepared.face);

  const property = role === "interface" ? "--anvil-font-sans" : "--anvil-font-mono";
  const fallback = role === "interface" ? "--anvil-default-sans" : "--anvil-default-mono";
  const style = document.documentElement.style;
  if (prepared.family) {
    style.setProperty(property, `${prepared.family}, var(${fallback})`);
  } else {
    style.removeProperty(property);
  }
}
