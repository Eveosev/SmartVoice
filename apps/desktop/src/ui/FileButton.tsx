import { useRef } from "react";
import { Button } from "./Button";

type Props = {
  accept?: string;
  disabled?: boolean;
  children: string;
  onFile: (file: File) => void;
};

export function FileButton({ accept, disabled, children, onFile }: Props) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <Button disabled={disabled} onClick={() => input.current?.click()}>
        {children}
      </Button>
      <input
        ref={input}
        className="file-input"
        type="file"
        accept={accept}
        tabIndex={-1}
        onChange={(event) => {
          const file = event.target.files?.[0];
          if (file) onFile(file);
          event.target.value = "";
        }}
      />
    </>
  );
}
