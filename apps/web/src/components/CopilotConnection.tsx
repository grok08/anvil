import { useEffect, useRef, useState } from "react";
import type { CopilotDeviceFlowStart } from "@anvil/protocol";
import { disconnectCopilot, pollCopilotDeviceFlow, startCopilotDeviceFlow } from "../api/client.ts";

export function CopilotConnection({ connected, onClose, onChange }: {
  connected: boolean;
  onClose: () => void;
  onChange: (connected: boolean) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [flow, setFlow] = useState<CopilotDeviceFlowStart>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => { dialog.current?.showModal(); }, []);

  useEffect(() => {
    if (!flow) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let interval = flow.interval * 1000;
    const expires = Date.now() + flow.expiresIn * 1000;
    async function poll() {
      if (!flow) return;
      try {
        if (Date.now() >= expires) throw new Error("The device code expired. Request a new code.");
        const { status } = await pollCopilotDeviceFlow(flow.deviceCode, controller.signal);
        if (controller.signal.aborted) return;
        if (status === "authorized") {
          setFlow(undefined);
          onChange(true);
          return;
        }
        if (status === "denied" || status === "expired") {
          throw new Error(status === "denied" ? "GitHub denied the authorization." : "The device code expired.");
        }
        if (status === "slow_down") interval += 5000;
        timer = setTimeout(poll, interval);
      } catch (failure) {
        if (controller.signal.aborted) return;
        setError(String(failure instanceof Error ? failure.message : failure));
        setFlow(undefined);
      }
    }
    timer = setTimeout(poll, interval);
    return () => { controller.abort(); clearTimeout(timer); };
  }, [flow, onChange]);

  async function toggle() {
    setError("");
    setBusy(true);
    try {
      if (connected) {
        await disconnectCopilot();
        onChange(false);
      } else {
        setFlow(await startCopilotDeviceFlow());
      }
    } catch (failure) {
      setError(String(failure instanceof Error ? failure.message : failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <dialog ref={dialog} onCancel={onClose} aria-labelledby="copilot-title"
      className="anvil-glass anvil-glass-popover fixed inset-0 m-auto max-h-[90dvh] w-[min(90vw,26rem)] overflow-auto rounded-[1.4rem] p-6 text-foreground backdrop:bg-slate-950/50">
      <h2 id="copilot-title" className="text-lg font-semibold">GitHub Copilot</h2>
      {flow ? (
        <div className="my-4 space-y-2 text-sm">
          <p>Enter this one-time code on GitHub to connect your subscription.</p>
          <code className="block rounded bg-muted p-3 text-center text-lg">{flow.userCode}</code>
          <a href={flow.verificationUri} target="_blank" rel="noreferrer" className="underline">Open GitHub device activation</a>
        </div>
      ) : <p className="my-4 text-sm text-muted-foreground">{connected ? "Connected" : "Connect your GitHub Copilot subscription to use Copilot models."}</p>}
      {error && <p role="alert" className="my-3 text-sm text-destructive">{error}</p>}
      <div className="flex justify-end gap-2">
        <button type="button" onClick={onClose} className="rounded-lg px-3 py-2 text-sm hover:bg-muted">Close</button>
        {!flow && <button type="button" onClick={() => void toggle()} disabled={busy}
          className="rounded-lg bg-primary px-3 py-2 text-sm text-primary-foreground disabled:opacity-50">
          {connected ? "Disconnect" : "Generate device code"}
        </button>}
      </div>
    </dialog>
  );
}
