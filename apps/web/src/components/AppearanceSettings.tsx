import { useEffect, useRef, useState, type MouseEvent } from "react";
import { Moon, Sun, X } from "lucide-react";
import { FONT_PRESETS, type FontChoice, type FontChoices, type FontRole } from "../lib/fonts.ts";

interface AppearanceSettingsProps {
  darkMode: boolean;
  onToggleTheme: () => void;
  choices: FontChoices | null;
  busy: boolean;
  error: string;
  changeFont: (role: FontRole, choice: FontChoice) => Promise<void>;
  onClose: () => void;
}

const fieldClass =
  "min-w-0 rounded-lg border border-input bg-background px-3 py-2 text-sm text-foreground";

function isBackdropClick(event: MouseEvent<HTMLDialogElement>): boolean {
  if (event.target !== event.currentTarget) return false;
  // Native dialogs retarget backdrop events to the dialog itself.
  const { left, right, top, bottom } = event.currentTarget.getBoundingClientRect();
  return event.clientX < left || event.clientX >= right ||
    event.clientY < top || event.clientY >= bottom;
}

function FontPicker({ role, choice, busy, changeFont }: {
  role: FontRole;
  choice: FontChoice;
  busy: boolean;
  changeFont: AppearanceSettingsProps["changeFont"];
}) {
  const [customSource, setCustomSource] = useState<"installed" | "file" | null>(null);
  const [family, setFamily] = useState(choice.source === "installed" ? choice.family : "");
  const selected = customSource ?? (choice.source === "preset" ? choice.preset : choice.source);
  const label = role === "interface" ? "Interface font" : "Code font";
  const id = `appearance-font-${role}`;
  const presets = FONT_PRESETS[role];

  return (
    <fieldset disabled={busy} className="space-y-2 disabled:opacity-65">
      <label htmlFor={id} className="block text-sm font-semibold">{label}</label>
      <select
        id={id}
        className={`w-full ${fieldClass}`}
        value={selected}
        onChange={(event) => {
          const value = event.currentTarget.value;
          if (value === "installed" || value === "file") {
            setCustomSource(value);
            return;
          }
          const preset = presets.find((item) => item.value === value);
          if (preset) {
            setCustomSource(null);
            void changeFont(role, { source: "preset", preset: preset.value });
          }
        }}
      >
        {presets.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
        <option value="installed">Installed font…</option>
        <option value="file">Font file…</option>
      </select>

      {selected === "installed" && (
        <form
          className="flex gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            void changeFont(role, { source: "installed", family: family.trim() });
          }}
        >
          <label htmlFor={`${id}-family`} className="sr-only">{label} family name</label>
          <input
            id={`${id}-family`}
            className={`flex-1 ${fieldClass}`}
            value={family}
            onChange={(event) => setFamily(event.target.value)}
            placeholder={role === "interface" ? "e.g. Avenir Next" : "e.g. Cascadia Code"}
          />
          <button
            type="submit"
            disabled={!family.trim()}
            className="rounded-lg border border-border bg-secondary px-3 text-sm hover:bg-accent disabled:opacity-50"
          >
            Apply
          </button>
        </form>
      )}

      {selected === "file" && (
        <div className="space-y-1.5">
          <label htmlFor={`${id}-file`} className="sr-only">{label} file</label>
          <input
            type="file"
            id={`${id}-file`}
            accept=".woff2,.woff,.ttf,.otf"
            className="w-full min-w-0 truncate text-xs text-muted-foreground file:mr-2 file:rounded-lg file:border file:border-border file:bg-secondary file:px-3 file:py-1.5 file:text-foreground"
            onChange={(event) => {
              const file = event.currentTarget.files?.[0];
              event.currentTarget.value = "";
              if (file) void changeFont(role, { source: "file", file });
            }}
          />
          {choice.source === "file" && <p className="truncate text-xs text-muted-foreground">{choice.file.name}</p>}
        </div>
      )}

      <div className="rounded-lg border border-border bg-background/60 px-3 py-2.5 text-sm text-muted-foreground">
        {role === "interface" ? (
          <span>The quick brown fox jumps over the lazy dog.</span>
        ) : (
          <code className="font-mono">App → code !== prose 012345</code>
        )}
      </div>
    </fieldset>
  );
}

export function AppearanceSettings({
  darkMode,
  onToggleTheme,
  choices,
  busy,
  error,
  changeFont,
  onClose,
}: AppearanceSettingsProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const pressedBackdrop = useRef(false);
  useEffect(() => { dialog.current?.showModal(); }, []);

  return (
    <dialog
      ref={dialog}
      onClose={onClose}
      onPointerDown={(event) => { pressedBackdrop.current = isBackdropClick(event); }}
      onClick={(event) => {
        if (pressedBackdrop.current && isBackdropClick(event)) event.currentTarget.close();
        pressedBackdrop.current = false;
      }}
      aria-labelledby="appearance-title"
      className="anvil-glass anvil-glass-popover fixed inset-0 m-auto max-h-[90dvh] w-[min(94vw,27rem)] overflow-auto rounded-[1.4rem] p-4 text-foreground backdrop:bg-slate-950/50 sm:p-5"
    >
      <div className="flex items-center justify-between border-b border-border pb-3">
        <h2 id="appearance-title" className="text-lg font-semibold">Appearance</h2>
        <button
          type="button"
          aria-label="Close Appearance"
          onClick={() => dialog.current?.close()}
          className="inline-flex size-8 items-center justify-center rounded-lg text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <X className="size-4" />
        </button>
      </div>

      <div className="mt-4 space-y-4">
        <div className="flex items-center justify-between gap-3">
          <span className="text-sm font-semibold">Color mode</span>
          <button
            type="button"
            aria-label={darkMode ? "Switch to light theme" : "Switch to dark theme"}
            onClick={onToggleTheme}
            className="inline-flex items-center gap-2 rounded-lg border border-border bg-secondary px-3 py-1.5 text-sm hover:bg-accent"
          >
            {darkMode ? <Moon className="size-4" /> : <Sun className="size-4" />}
            {darkMode ? "Dark" : "Light"}
          </button>
        </div>

        {choices ? (
          <>
            <FontPicker role="interface" choice={choices.interface} busy={busy} changeFont={changeFont} />
            <FontPicker role="code" choice={choices.code} busy={busy} changeFont={changeFont} />
            <p className="text-xs leading-relaxed text-muted-foreground">
              Use the family name of an installed font, or choose a local WOFF2, WOFF, TTF, or OTF file.
              Font choices and files are saved in this browser.
            </p>
          </>
        ) : (
          <p role="status" className="text-sm text-muted-foreground">Loading fonts…</p>
        )}
        {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
      </div>
    </dialog>
  );
}
