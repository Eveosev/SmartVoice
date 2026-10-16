import type { ReactNode } from "react";

type Props = {
  title?: string;
  extra?: ReactNode;
  children: ReactNode;
  className?: string;
};

export function Card({ title, extra, children, className }: Props) {
  return (
    <section className={className ? `card ${className}` : "card"}>
      {title ? (
        <div className="card-title">
          <h2>{title}</h2>
          {extra}
        </div>
      ) : null}
      {children}
    </section>
  );
}
