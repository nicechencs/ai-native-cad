/**
 * Five-layer tri-state validation panel.
 * Each layer is PASS, FAIL, or UNKNOWN. A failed check can jump to its node or TopoRef.
 */
import { createContext, useContext, useMemo, type ReactNode } from "react";
import type { CanonicalGraph } from "../../types/graphIr.ts";
import type { VerificationReport } from "../../types/verification.ts";
import {
  buildValidationPanelModel,
  verdictClassName,
  type ValidationJumpTarget,
} from "./validationPanelModel.ts";

export interface ValidationVerifyContextValue {
  readonly onRunVerify?: () => void;
  readonly verifying?: boolean;
}

const ValidationVerifyContext = createContext<ValidationVerifyContextValue | null>(null);

export function ValidationVerifyProvider({
  onRunVerify,
  verifying = false,
  children,
}: ValidationVerifyContextValue & { readonly children: ReactNode }) {
  const value = useMemo(() => ({ onRunVerify, verifying }), [onRunVerify, verifying]);
  return <ValidationVerifyContext.Provider value={value}>{children}</ValidationVerifyContext.Provider>;
}

export interface ValidationPanelProps {
  readonly report: VerificationReport;
  readonly graph?: CanonicalGraph | null;
  readonly onJump?: (target: ValidationJumpTarget) => void;
  readonly onRunVerify?: () => void;
  readonly verifying?: boolean;
}

const LAYER_EXPLANATIONS: Readonly<Record<string, string>> = {
  L0_structure_units: "L0 · 结构与单位检查：确认模型参数语法和长度单位有效",
  L1_geometry_topology: "L1 · 几何闭合检查：确认三维实体表面完全闭合、没有破面",
  L2_interfaces_constraints: "L2 · 尺寸与约束检查：确认零件尺寸在允许空间范围和公差内",
  L3_manufacturability_physics: "L3 · 加工工艺检查：确认壁厚、孔径满足加工和制造要求",
  L4_interop_roundtrip: "L4 · 导出兼容检查：确认可正常导出 STEP / 图纸等标准文件",
};

function formatVerdictLabel(verdict: string): string {
  switch (verdict) {
    case "PASS":
      return "通过";
    case "FAIL":
      return "未通过";
    default:
      return "未检查";
  }
}

export function ValidationPanel({
  report,
  graph,
  onJump,
  onRunVerify,
  verifying,
}: ValidationPanelProps) {
  const model = buildValidationPanelModel(report);
  const verifyCtx = useContext(ValidationVerifyContext);
  const runVerify = onRunVerify ?? verifyCtx?.onRunVerify;
  const isVerifying = verifying ?? verifyCtx?.verifying ?? false;

  return (
    <section className="validation-panel" aria-label="五层验证">
      <div className="card-header">
        <span className="card-title">质量检查</span>
        <div className="validation-header-actions">
          {runVerify ? (
            <button
              type="button"
              className="pill-btn validation-verify-btn"
              aria-label="立即运行五层验证门禁"
              disabled={isVerifying}
              onClick={runVerify}
            >
              {isVerifying ? "检查中…" : "立即检查"}
            </button>
          ) : null}
          <span className={verdictClassName(model.overall)} data-verdict={model.overall}>
            {formatVerdictLabel(model.overall)}
          </span>
        </div>
      </div>
      <div className="validation-meta-row">
        <p className="validation-kernel">几何引擎：{model.kernelLabel}</p>
      </div>
      <ul className="validation-layers" aria-label="验证分层">
        {model.badges.map((badge) => (
          <li key={badge.layer} title={LAYER_EXPLANATIONS[badge.layer] ?? badge.layer}>
            <span className="diag-code">{badge.shortLabel}</span>
            <span
              className={verdictClassName(badge.verdict)}
              data-layer={badge.layer}
              data-verdict={badge.verdict}
              data-tone={badge.tone}
              aria-label={`${badge.shortLabel} ${formatVerdictLabel(badge.verdict)}`}
            >
              {badge.verdict === "UNKNOWN" ? "—" : formatVerdictLabel(badge.verdict)}
            </span>
          </li>
        ))}
      </ul>
      {model.jumps.length === 0 ? (
        <p className="workbench-panel-empty">
          {model.overall === "UNKNOWN" ? "尚未执行检查。" : "没有失败项。"}
        </p>
      ) : (
        <ul className="diag-list" aria-label="违例定位">
          {model.jumps.map((jump) => {
            const target = jump.topoRef ?? jump.nodeId;
            const nodeId = jump.nodeId && graph && Object.hasOwn(graph.nodes, jump.nodeId) ? jump.nodeId : null;
            const canJump = Boolean(onJump) && Boolean(jump.topoRef || nodeId);
            return (
              <li key={`${jump.layer}-${jump.code}-${target ?? "none"}`}>
                <button
                  type="button"
                  className="diag-item diag-error"
                  disabled={!canJump}
                  onClick={() => {
                    if (canJump) onJump?.({ ...jump, nodeId });
                  }}
                >
                  <div className="diag-item-top">
                    <span className="diag-code">{jump.code}</span>
                    <span className="diag-loc">{target ?? jump.layer}</span>
                  </div>
                  <div className="diag-msg">{jump.message}</div>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
