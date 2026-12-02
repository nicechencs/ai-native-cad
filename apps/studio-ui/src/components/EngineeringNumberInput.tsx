import { useEffect, useId, useRef, useState, type CSSProperties, type ReactNode } from "react";
import {
  getLocaleDecimalSeparator,
  parseEngineeringNumberDetailed,
} from "../../../../packages/workbench-shared/src/i18n/index.ts";
import { isImeComposingEvent } from "../core/commands/commandRegistry.ts";
import { useI18n } from "../core/i18n/i18nContext.tsx";

export interface EngineeringNumberInputProps {
  readonly value: number;
  readonly onCommit: (value: number) => void;
  readonly commitOnChange?: boolean;
  readonly onValidityChange?: (valid: boolean) => void;
  readonly min?: number;
  readonly max?: number;
  readonly step?: number;
  readonly allowEmpty?: boolean;
  readonly allowUnitSuffix?: boolean;
  readonly allowedUnits?: readonly string[];
  readonly formatOptions?: Parameters<ReturnType<typeof useI18n>["formatNumber"]>[1];
  readonly className?: string;
  readonly wrapClassName?: string;
  readonly inputWrapClassName?: string;
  readonly style?: CSSProperties;
  readonly ariaLabel?: string;
  readonly id?: string;
  readonly placeholder?: string;
  readonly disabled?: boolean;
  readonly readOnly?: boolean;
  readonly testId?: string;
  readonly suffix?: ReactNode;
}

export function EngineeringNumberInput({
  value,
  onCommit,
  commitOnChange = false,
  onValidityChange,
  min,
  max,
  step = 0.5,
  allowEmpty = false,
  allowUnitSuffix = false,
  allowedUnits,
  formatOptions,
  className,
  wrapClassName,
  inputWrapClassName,
  style,
  ariaLabel,
  id,
  placeholder,
  disabled = false,
  readOnly = false,
  testId,
  suffix,
}: EngineeringNumberInputProps) {
  const { t, resolvedLocale, decimalSeparator, formatNumber } = useI18n();
  const errorId = useId();
  const [draft, setDraft] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const focusedRef = useRef(false);
  const escapedRef = useRef(false);
  const prevValueRef = useRef(value);
  const onValidityChangeRef = useRef(onValidityChange);
  onValidityChangeRef.current = onValidityChange;
  const lastValidRef = useRef(true);

  const reportValidity = (valid: boolean) => {
    if (lastValidRef.current !== valid) {
      lastValidRef.current = valid;
      onValidityChangeRef.current?.(valid);
    }
  };

  useEffect(() => () => {
    if (!lastValidRef.current) {
      onValidityChangeRef.current?.(true);
    }
  }, []);

  if (!Object.is(prevValueRef.current, value)) {
    prevValueRef.current = value;
    if (!focusedRef.current) {
      if (draft !== null) setDraft(null);
      if (error !== null) setError(null);
      reportValidity(true);
    }
  }

  const expectedSeparator = decimalSeparator === "locale" && getLocaleDecimalSeparator(resolvedLocale) === "," ? "," : ".";
  const effectiveDecimalSeparator = expectedSeparator === "," ? "locale" : "dot";
  const displayValue = Number.isFinite(value) ? formatNumber(value, formatOptions) : "";
  const currentText = draft ?? displayValue;

  const parseOptions = {
    locale: resolvedLocale,
    decimalSeparator: effectiveDecimalSeparator,
    allowUnitSuffix,
    ...(allowedUnits !== undefined ? { allowedUnits } : {}),
  } as const;

  const evaluateRaw = (raw: string):
    | { readonly ok: true; readonly kind: "number"; readonly value: number }
    | { readonly ok: true; readonly kind: "empty" }
    | { readonly ok: false; readonly errorMessage: string } => {
    const parsed = parseEngineeringNumberDetailed(raw, parseOptions);
    if (!parsed.ok) {
      if (parsed.reason === "empty" && allowEmpty) {
        return { ok: true, kind: "empty" };
      }
      return {
        ok: false,
        errorMessage: parsed.reason === "unsupported_unit"
          ? t("common.numberInput.unsupportedUnit")
          : t("common.numberInput.invalidFormat", { separator: expectedSeparator }),
      };
    }

    const belowMin = min !== undefined && parsed.value < min;
    const aboveMax = max !== undefined && parsed.value > max;
    if (belowMin || aboveMax) {
      if (min !== undefined && max !== undefined) {
        return {
          ok: false,
          errorMessage: t("common.numberInput.outOfRange", {
            min: formatNumber(min, formatOptions),
            max: formatNumber(max, formatOptions),
          }),
        };
      }
      if (belowMin && min !== undefined) {
        return {
          ok: false,
          errorMessage: t("common.numberInput.belowMin", { min: formatNumber(min, formatOptions) }),
        };
      }
      if (max !== undefined) {
        return {
          ok: false,
          errorMessage: t("common.numberInput.aboveMax", { max: formatNumber(max, formatOptions) }),
        };
      }
    }

    return { ok: true, kind: "number", value: parsed.value };
  };

  const commitText = (raw: string): boolean => {
    const evaluation = evaluateRaw(raw);
    if (!evaluation.ok) {
      setDraft(raw);
      setError(evaluation.errorMessage);
      reportValidity(false);
      return false;
    }

    setDraft(null);
    setError(null);
    reportValidity(true);
    if (evaluation.kind === "empty") {
      if (!Number.isNaN(value)) onCommit(Number.NaN);
    } else if (!Object.is(evaluation.value, value)) {
      onCommit(evaluation.value);
    }
    return true;
  };

  const stepBy = (direction: 1 | -1) => {
    if (disabled || readOnly) return;
    const parsedDraft = draft !== null ? parseEngineeringNumberDetailed(draft, parseOptions) : null;
    const base = parsedDraft?.ok
      ? parsedDraft.value
      : Number.isFinite(value)
        ? value
        : 0;
    const stepped = Number((base + direction * step).toPrecision(15));
    const next = Math.min(max ?? Infinity, Math.max(min ?? -Infinity, stepped));
    setError(null);
    reportValidity(true);
    setDraft(focusedRef.current ? formatNumber(next, formatOptions) : null);
    if (!Object.is(next, value)) {
      onCommit(next);
    }
  };

  const inputElement = (
    <input
      id={id}
      type="text"
      inputMode="decimal"
      className={className}
      style={style}
      aria-label={ariaLabel}
      aria-invalid={error ? "true" : undefined}
      aria-describedby={error ? errorId : undefined}
      data-testid={testId}
      placeholder={placeholder}
      disabled={disabled}
      readOnly={readOnly}
      value={currentText}
      onFocus={() => {
        escapedRef.current = false;
        focusedRef.current = true;
        if (draft === null) setDraft(displayValue);
      }}
      onBlur={() => {
        focusedRef.current = false;
        if (escapedRef.current) {
          escapedRef.current = false;
          return;
        }
        if (readOnly || disabled) return;
        if (draft !== null) {
          commitText(draft);
        }
      }}
      onChange={(event) => {
        escapedRef.current = false;
        const raw = event.currentTarget.value;
        setDraft(raw);
        if (error !== null) setError(null);
        if (commitOnChange && !readOnly && !disabled) {
          const evaluation = evaluateRaw(raw);
          if (evaluation.ok) {
            reportValidity(true);
            if (evaluation.kind === "empty") {
              if (!Number.isNaN(value)) onCommit(Number.NaN);
            } else if (!Object.is(evaluation.value, value)) {
              onCommit(evaluation.value);
            }
          } else {
            reportValidity(false);
          }
        }
      }}
      onKeyDown={(event) => {
        if (isImeComposingEvent({
          isComposing: event.nativeEvent.isComposing,
          key: event.key,
          keyCode: event.keyCode,
        })) {
          return;
        }
        if (event.key === "ArrowUp" || event.key === "ArrowDown") {
          event.preventDefault();
          stepBy(event.key === "ArrowUp" ? 1 : -1);
          return;
        }
        if (event.key === "Enter") {
          event.preventDefault();
          commitText(draft ?? displayValue);
          return;
        }
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          escapedRef.current = true;
          setDraft(null);
          setError(null);
          reportValidity(true);
          focusedRef.current = false;
          event.currentTarget.blur();
        }
      }}
    />
  );

  return (
    <span className={wrapClassName ? `engineering-number-wrap ${wrapClassName}` : "engineering-number-wrap"}>
      {inputWrapClassName || suffix ? (
        <span className={inputWrapClassName ?? "engineering-number-row"}>
          {inputElement}
          {suffix}
        </span>
      ) : (
        inputElement
      )}
      {error ? (
        <span id={errorId} role="alert" className="engineering-number-error">
          {error}
        </span>
      ) : null}
    </span>
  );
}
