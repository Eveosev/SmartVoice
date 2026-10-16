type Props = {
  label: string;
  value: string;
  unit?: string;
};

export function StatCard({ label, value, unit }: Props) {
  return (
    <article className="card stat-card">
      <div className="k">{label}</div>
      <div className="v num">
        {value}
        {unit ? <small>{unit}</small> : null}
      </div>
    </article>
  );
}
