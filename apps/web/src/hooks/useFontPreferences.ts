import { useEffect, useRef, useState } from "react";
import {
  applyFont,
  DEFAULT_FONT_CHOICES,
  FONT_ROLES,
  prepareFont,
  readFontChoices,
  saveFontChoice,
  type FontChoice,
  type FontChoices,
  type FontRole,
} from "../lib/fonts.ts";

export function useFontPreferences() {
  const [choices, setChoices] = useState<FontChoices | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const saving = useRef(false);
  const faces = useRef<Partial<Record<FontRole, FontFace>>>({});

  useEffect(() => {
    let active = true;

    async function restore() {
      try {
        const stored = await readFontChoices();
        const prepared = await Promise.allSettled(
          FONT_ROLES.map((role) => prepareFont(role, stored[role])),
        );
        if (!active) return;

        FONT_ROLES.forEach((role, index) => {
          const result = prepared[index];
          if (result?.status === "fulfilled") {
            applyFont(role, result.value, faces.current[role]);
            if (result.value.face) faces.current[role] = result.value.face;
          } else {
            stored[role] = DEFAULT_FONT_CHOICES[role];
            setError("A saved font could not be loaded. Its default font is in use.");
          }
        });
        setChoices(stored);
      } catch {
        if (!active) return;
        setChoices(DEFAULT_FONT_CHOICES);
        setError("Font preferences could not be loaded from this browser.");
      }
    }

    void restore();
    return () => {
      active = false;
      for (const role of FONT_ROLES) {
        applyFont(role, { family: null }, faces.current[role]);
      }
      faces.current = {};
    };
  }, []);

  async function changeFont(role: FontRole, choice: FontChoice) {
    if (saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      const prepared = await prepareFont(role, choice);
      try {
        await saveFontChoice(role, choice);
      } catch {
        setError("This browser could not save the font. It will apply until you reload.");
      }
      applyFont(role, prepared, faces.current[role]);
      delete faces.current[role];
      if (prepared.face) faces.current[role] = prepared.face;
      setChoices((current) => ({ ...(current ?? DEFAULT_FONT_CHOICES), [role]: choice }));
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "This font could not be loaded.");
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  return { choices, busy, error, changeFont };
}
