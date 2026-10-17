type Props = {
  label?: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  error?: string | null;
  disabled?: boolean;
  id?: string;
  wide?: boolean;
  compact?: boolean;
  multiline?: boolean;
  plain?: boolean;
  secret?: boolean;
};

export function Input({
  label,
  value,
  onChange,
  placeholder,
  error,
  disabled,
  id,
  wide,
  compact,
  multiline,
  plain,
  secret,
}: Props) {
  const className = ["field", wide ? "wide" : "", compact ? "field-compact" : "", error ? "has-error" : ""]
    .filter(Boolean)
    .join(" ");
  const control = multiline ? (
    <textarea
      id={id}
      className={className}
      value={value}
      placeholder={placeholder}
      disabled={disabled}
      onChange={(event) => onChange(event.target.value)}
    />
  ) : (
    <input
      id={id}
      className={className}
      type={secret ? "password" : "text"}
      autoComplete={secret ? "off" : undefined}
      value={value}
      placeholder={placeholder}
      disabled={disabled}
      onChange={(event) => onChange(event.target.value)}
    />
  );
  if (plain && !label && !error) return control;
  return (
    <label className="field-block" htmlFor={id}>
      {label ? <span>{label}</span> : null}
      {control}
      {error ? (
        <span className="field-error" role="alert">
          {error}
        </span>
      ) : null}
    </label>
  );
}
