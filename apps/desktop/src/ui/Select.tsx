type Option = { value: string; label: string };

type Props = {
  label?: string;
  value: string;
  onChange: (value: string) => void;
  options: Option[];
  disabled?: boolean;
  id?: string;
  ariaLabel?: string;
};

export function Select({ label, value, onChange, options, disabled, id, ariaLabel }: Props) {
  return (
    <label className={label ? "field-block" : undefined} htmlFor={id}>
      {label ? <span>{label}</span> : null}
      <select
        id={id}
        className="select"
        value={value}
        disabled={disabled}
        aria-label={ariaLabel ?? label}
        onChange={(event) => onChange(event.target.value)}
      >
        {options.map((option) => (
          <option key={option.value} value={option.value}>
            {option.label}
          </option>
        ))}
      </select>
    </label>
  );
}
