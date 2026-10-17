import type { ButtonHTMLAttributes, ReactNode } from "react";

type Variant = "primary" | "secondary" | "ghost" | "danger" | "danger-ghost";

type Props = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: Variant;
  children?: ReactNode;
};

export function Button({ variant = "secondary", className, type = "button", ...props }: Props) {
  const names = ["btn", variant === "secondary" ? "" : variant, className].filter(Boolean).join(" ");
  return <button type={type} className={names} {...props} />;
}
