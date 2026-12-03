import { useCallback, useEffect, useRef, useState } from "react";

import { startVoiceRecording, type VoiceRecording } from "../lib/voice";

/**
 * Recording one voice message for the composer: start, then either
 * finish (the recording is handed over as a WAV file) or cancel. `seconds`
 * counts up while it records. A recording still running when the composer
 * goes away is thrown away, and the microphone let go.
 */
export function useVoiceRecorder(onRecorded: (file: File) => void) {
  const [state, setState] = useState<"idle" | "recording" | "saving">("idle");
  const [seconds, setSeconds] = useState(0);
  /** The microphone was refused, or the recording could not be read. */
  const [failed, setFailed] = useState(false);
  const recording = useRef<VoiceRecording | null>(null);
  const onRecordedRef = useRef(onRecorded);
  onRecordedRef.current = onRecorded;

  const finish = useCallback(async () => {
    const current = recording.current;
    if (!current) return;
    recording.current = null;
    setState("saving");
    try {
      onRecordedRef.current(await current.finish());
    } catch {
      setFailed(true);
    } finally {
      setState("idle");
    }
  }, []);

  const start = useCallback(async () => {
    if (recording.current) return;
    setFailed(false);
    setSeconds(0);
    try {
      recording.current = await startVoiceRecording(() => void finish());
      setState("recording");
    } catch {
      setFailed(true);
    }
  }, [finish]);

  const cancel = useCallback(() => {
    recording.current?.cancel();
    recording.current = null;
    setState("idle");
  }, []);

  useEffect(() => {
    if (state !== "recording") return;
    const startedAt = Date.now();
    const tick = setInterval(() => setSeconds(Math.floor((Date.now() - startedAt) / 1000)), 250);
    return () => clearInterval(tick);
  }, [state]);

  useEffect(
    () => () => {
      recording.current?.cancel();
      recording.current = null;
    },
    [],
  );

  return { state, seconds, failed, start, finish, cancel, dismiss: () => setFailed(false) };
}
