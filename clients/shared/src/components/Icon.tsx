// A small stroke icon set (24px grid, 1.75 stroke), drawn for this product.
// Icons support words; they never replace them.

const PATHS = {
  check: "M5 12.5l4.5 4.5L19 7.5",
  x: "M6 6l12 12M18 6L6 18",
  triangle: "M12 3.5l9 16H3z M12 10v4.5 M12 17.2v.3",
  diamond: "M12 3l9 9-9 9-9-9z M12 8.5v4.5 M12 15.7v.3",
  circle: "M12 3.5a8.5 8.5 0 1 0 0 17a8.5 8.5 0 1 0 0-17z M12 8v5 M12 15.7v.3",
  info: "M12 3.5a8.5 8.5 0 1 0 0 17a8.5 8.5 0 1 0 0-17z M12 11v5 M12 7.8v.3",
  lock: "M6.5 11h11v9h-11z M8.5 11V8a3.5 3.5 0 0 1 7 0v3",
  unlock: "M6.5 11h11v9h-11z M8.5 11V8a3.5 3.5 0 0 1 6.8-1.2",
  home: "M4 11l8-7 8 7 M6.5 9.5V20h11V9.5",
  camera: "M4 8h3l2-2.5h6L17 8h3v11H4z M12 10a3.5 3.5 0 1 0 0 7a3.5 3.5 0 1 0 0-7z",
  pin: "M12 21s-6.5-6-6.5-11a6.5 6.5 0 0 1 13 0c0 5-6.5 11-6.5 11z M12 7.5a2.5 2.5 0 1 0 0 5a2.5 2.5 0 1 0 0-5z",
  crosshair: "M12 3v4 M12 17v4 M3 12h4 M17 12h4 M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8z",
  layers: "M12 4l9 4.5-9 4.5-9-4.5z M3 13l9 4.5 9-4.5",
  logout: "M14 4h5v16h-5 M10 8l-4 4 4 4 M6 12h10",
  sun: "M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8z M12 2.5v2 M12 19.5v2 M2.5 12h2 M19.5 12h2 M5.3 5.3l1.4 1.4 M17.3 17.3l1.4 1.4 M5.3 18.7l1.4-1.4 M17.3 6.7l1.4-1.4",
  moon: "M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10z",
  bright: "M12 6.5a5.5 5.5 0 1 0 0 11a5.5 5.5 0 1 0 0-11z M12 1.5v2.5 M12 20v2.5 M1.5 12H4 M20 12h2.5 M4.6 4.6l1.8 1.8 M17.6 17.6l1.8 1.8 M4.6 19.4l1.8-1.8 M17.6 6.4l1.8-1.8",
  chevron: "M8 10l4 4 4-4",
  chevronUp: "M8 14l4-4 4 4",
  bell: "M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15z M10 20.5a2 2 0 0 0 4 0",
  bellOff: "M6 16V11a6 6 0 0 1 9.5-4.9 M18 11v5l1.5 2H8 M10 20.5a2 2 0 0 0 4 0 M4 4l16 16",
  power: "M12 3v8 M7 6.5a7 7 0 1 0 10 0",
  arrowUp: "M12 19V5 M6 11l6-6 6 6",
  arrowDown: "M12 5v14 M6 13l6 6 6-6",
  pause: "M9 6v12 M15 6v12",
  route: "M6 18a2 2 0 1 0 0 .1 M18 6a2 2 0 1 0 0 .1 M8 18h6a3 3 0 0 0 0-6h-4a3 3 0 0 1 0-6h6",
  return: "M9 14l-5-5 5-5 M4 9h10a6 6 0 0 1 0 12h-3",
  landing: "M12 4v11 M7 11l5 5 5-5 M5 20h14",
  alert: "M12 3.5l9 16H3z M12 10v4.5 M12 17.2v.3",
  signal: "M4 19v-2 M9 19v-6 M14 19v-10 M19 19V5",
  battery: "M3 8h15v8H3z M21 11v2 M6 11v2",
  satellite: "M8 8l8 8 M5.5 10.5l5-5 3 3-5 5z M13.5 18.5l5-5 M16 21a5 5 0 0 0 5-5",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 18, className, title }: { name: IconName; size?: number; className?: string; title?: string }) {
  return (
    <svg
      className={`icon ${className ?? ""}`}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.75}
      strokeLinecap="round"
      strokeLinejoin="round"
      role={title ? "img" : undefined}
      aria-hidden={title ? undefined : true}
      aria-label={title}
    >
      <path d={PATHS[name]} />
    </svg>
  );
}

/** Aircraft mark used for the brand and the map symbol. */
export function AircraftMark({ size = 20 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="-16 -16 32 32" aria-hidden="true">
      <path d="M0,-13 L8.5,11 L0,6.5 L-8.5,11 Z" fill="currentColor" />
    </svg>
  );
}
