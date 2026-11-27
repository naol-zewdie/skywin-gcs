// Alert tones (UI-01): a repeating two-tone for unacknowledged critical alerts, a single tone
// for a new warning. Cautions and info are silent.

let ctx: AudioContext | null = null;

function audio(): AudioContext | null {
  try {
    ctx ??= new AudioContext();
    if (ctx.state === "suspended") void ctx.resume();
    return ctx;
  } catch {
    return null;
  }
}

function beep(freq: number, start: number, dur: number, gain = 0.15) {
  const a = audio();
  if (!a) return;
  const o = a.createOscillator();
  const g = a.createGain();
  o.type = "sine";
  o.frequency.value = freq;
  g.gain.setValueAtTime(0, a.currentTime + start);
  g.gain.linearRampToValueAtTime(gain, a.currentTime + start + 0.01);
  g.gain.setValueAtTime(gain, a.currentTime + start + dur - 0.03);
  g.gain.linearRampToValueAtTime(0, a.currentTime + start + dur);
  o.connect(g).connect(a.destination);
  o.start(a.currentTime + start);
  o.stop(a.currentTime + start + dur + 0.02);
}

export function playCritical() {
  beep(988, 0, 0.18);
  beep(740, 0.22, 0.18);
}

export function playWarning() {
  beep(660, 0, 0.25, 0.12);
}

/** Browsers only allow audio after a user gesture; call this from the login click. */
export function unlockAudio() {
  audio();
}
