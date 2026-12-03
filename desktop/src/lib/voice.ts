/**
 * Recording a voice message. The microphone is recorded in whatever the
 * webview records (WebM/Opus on Windows and Linux, MP4/AAC on macOS),
 * then turned into a 16 kHz mono WAV: the one kind every engine and
 * every model that listens takes. A voice message is then a file like
 * any other attachment.
 */

/** What speech needs; about 1.9 MB a minute as 16-bit mono. */
export const VOICE_SAMPLE_RATE = 16_000;
/** A recording stops by itself here, well inside the engine's 20 MB. */
export const MAX_VOICE_SECONDS = 300;

/** Whether this webview can record at all. */
export function canRecordVoice(): boolean {
  return (
    typeof navigator !== "undefined" &&
    !!navigator.mediaDevices?.getUserMedia &&
    typeof MediaRecorder !== "undefined" &&
    typeof OfflineAudioContext !== "undefined"
  );
}

/** Mono samples in [-1, 1] as a 16-bit PCM WAV file's bytes. */
export function encodeWav(samples: Float32Array, sampleRate: number): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(new ArrayBuffer(44 + samples.length * 2));
  const view = new DataView(bytes.buffer);
  const ascii = (at: number, text: string) => {
    for (let i = 0; i < text.length; i++) view.setUint8(at + i, text.charCodeAt(i));
  };
  ascii(0, "RIFF");
  view.setUint32(4, 36 + samples.length * 2, true);
  ascii(8, "WAVE");
  ascii(12, "fmt ");
  view.setUint32(16, 16, true); // the format chunk's size
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // mono
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true); // bytes a second
  view.setUint16(32, 2, true); // bytes a sample
  view.setUint16(34, 16, true); // bits a sample
  ascii(36, "data");
  view.setUint32(40, samples.length * 2, true);
  for (let i = 0; i < samples.length; i++) {
    const s = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(44 + i * 2, s < 0 ? s * 0x8000 : s * 0x7fff, true);
  }
  return bytes;
}

/** A recorded blob as a 16 kHz mono WAV. */
async function toWav(recorded: Blob): Promise<Uint8Array<ArrayBuffer>> {
  const context = new AudioContext();
  try {
    const decoded = await context.decodeAudioData(await recorded.arrayBuffer());
    const frames = Math.max(1, Math.ceil(decoded.duration * VOICE_SAMPLE_RATE));
    // Rendering to one channel at the target rate mixes down and resamples.
    const offline = new OfflineAudioContext(1, frames, VOICE_SAMPLE_RATE);
    const source = offline.createBufferSource();
    source.buffer = decoded;
    source.connect(offline.destination);
    source.start();
    const rendered = await offline.startRendering();
    return encodeWav(rendered.getChannelData(0), VOICE_SAMPLE_RATE);
  } finally {
    void context.close();
  }
}

/** `voice-2026-12-03-140512.wav`: when it was recorded, in a file name. */
export function voiceFileName(at: Date): string {
  const two = (n: number) => String(n).padStart(2, "0");
  return (
    `voice-${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}` +
    `-${two(at.getHours())}${two(at.getMinutes())}${two(at.getSeconds())}.wav`
  );
}

/** A recording in progress. */
export interface VoiceRecording {
  /** Stop and get the recording as a WAV file. */
  finish(): Promise<File>;
  /** Stop and throw the recording away. */
  cancel(): void;
}

/**
 * Start recording from the microphone. Rejects when the person (or the
 * system) refuses the microphone. `onLimit` is called when the recording
 * reaches {@link MAX_VOICE_SECONDS}: finish it then.
 */
export async function startVoiceRecording(onLimit: () => void): Promise<VoiceRecording> {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  const recorder = new MediaRecorder(stream);
  const chunks: Blob[] = [];
  recorder.ondataavailable = (e) => {
    if (e.data.size > 0) chunks.push(e.data);
  };
  const startedAt = new Date();
  const limit = setTimeout(onLimit, MAX_VOICE_SECONDS * 1000);
  const release = () => {
    clearTimeout(limit);
    for (const track of stream.getTracks()) track.stop();
  };
  recorder.start();
  return {
    finish: () =>
      new Promise<File>((resolve, reject) => {
        const encode = () => {
          release();
          toWav(new Blob(chunks, { type: recorder.mimeType }))
            .then((wav) => resolve(new File([wav], voiceFileName(startedAt), { type: "audio/wav" })))
            .catch(reject);
        };
        if (recorder.state === "inactive") {
          encode();
          return;
        }
        recorder.onstop = encode;
        recorder.onerror = () => {
          release();
          reject(new Error("recording failed"));
        };
        recorder.stop();
      }),
    cancel: () => {
      recorder.onstop = null;
      if (recorder.state !== "inactive") recorder.stop();
      release();
    },
  };
}
