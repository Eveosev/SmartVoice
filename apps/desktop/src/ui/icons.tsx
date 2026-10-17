import type { ReactNode } from "react";

type IconProps = { className?: string };

function Svg({ className, children }: IconProps & { children: ReactNode }) {
  return (
    <svg className={className ?? "nav-icon"} viewBox="0 0 16 16" fill="none" aria-hidden>
      {children}
    </svg>
  );
}

const stroke = {
  stroke: "currentColor",
  strokeWidth: 1.5,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
};

export function IconHome(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M3 7.2 8 3l5 4.2V13a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V7.2Z" {...stroke} />
      <path d="M6.5 14V9.5h3V14" {...stroke} />
    </Svg>
  );
}

export function IconHistory(props: IconProps) {
  return (
    <Svg {...props}>
      <circle cx="8" cy="8" r="5.25" {...stroke} />
      <path d="M8 5.2V8l2 1.4" {...stroke} />
    </Svg>
  );
}

export function IconBook(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M3.5 3.2h6.2A2.3 2.3 0 0 1 12 5.5V13H5.2A1.7 1.7 0 0 1 3.5 11.3V3.2Z" {...stroke} />
      <path d="M3.5 11.3A1.7 1.7 0 0 1 5.2 9.6H12" {...stroke} />
    </Svg>
  );
}

export function IconSliders(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M3 4.5h10M3 8h10M3 11.5h10" {...stroke} />
      <circle cx="6" cy="4.5" r="1.2" fill="currentColor" />
      <circle cx="10" cy="8" r="1.2" fill="currentColor" />
      <circle cx="7" cy="11.5" r="1.2" fill="currentColor" />
    </Svg>
  );
}

export function IconCpu(props: IconProps) {
  return (
    <Svg {...props}>
      <rect x="4" y="4" width="8" height="8" rx="1.5" {...stroke} />
      <path d="M6.5 2.8v1.4M9.5 2.8v1.4M6.5 11.8v1.4M9.5 11.8v1.4M2.8 6.5h1.4M2.8 9.5h1.4M11.8 6.5h1.4M11.8 9.5h1.4" {...stroke} />
    </Svg>
  );
}

export function IconKey(props: IconProps) {
  return (
    <Svg {...props}>
      <rect x="2.2" y="6" width="11.6" height="7" rx="1.4" {...stroke} />
      <path d="M5 6V4.6a3 3 0 0 1 6 0V6" {...stroke} />
    </Svg>
  );
}

export function IconFlask(props: IconProps) {
  return (
    <Svg {...props}>
      <path d="M6.2 2.8h3.6M7 2.8v4.2L3.8 12a1.6 1.6 0 0 0 1.4 2.4h5.6A1.6 1.6 0 0 0 12.2 12L9 7V2.8" {...stroke} />
      <path d="M5.2 10.2h5.6" {...stroke} />
    </Svg>
  );
}
