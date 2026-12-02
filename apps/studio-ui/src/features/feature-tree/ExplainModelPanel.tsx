import { useI18n } from "../../core/i18n/i18nContext.tsx";
/**
 * Shows why a selected feature or dimension has its current value.
 * Formula dependencies come first, then the upstream features, contract clauses, and TopoRef lineage.
 */
import { useMemo } from "react";
import type { DesignContract } from "../../types/scene.ts";
import type { CanonicalGraph } from "../../types/graphIr.ts";
import { explainModel } from "./explainModel.ts";

export interface ExplainModelPanelProps {
  readonly graph: CanonicalGraph;
  readonly nodeId?: string | null;
  readonly parameterName?: string | null;
  readonly contract?: DesignContract | null;
}

export function ExplainModelPanel({
  graph,
  nodeId = null,
  parameterName = null,
  contract = null,
}: ExplainModelPanelProps) {
  const { t } = useI18n();
  const model = useMemo(
    () => explainModel({ graph, nodeId, parameterName, contract }),
    [contract, graph, nodeId, parameterName],
  );
  if (!model.nodeId && !model.parameterName) {
    return (
      <section className="panel-card inspector-section explain-model-panel" aria-label={t("modeling.explain.title")}>
        <h3 className="panel-card-title">{t("modeling.explain.title")}</h3>
        <p className="workbench-panel-empty">{t("modeling.explain.selectFeature")}</p>
      </section>
    );
  }

  return (
    <section className="panel-card inspector-section explain-model-panel" aria-label={t("modeling.explain.title")}>
      <header className="panel-card-header">
        <h3 className="panel-card-title">{t("modeling.explain.title")}</h3>
        <span className="mini-badge">{model.nodeName ?? model.parameterName}</span>
      </header>
      <h4 className="explain-heading">{t("modeling.explain.formulaChain")}</h4>
      {model.formulaChain.length === 0 ? (
        <p className="workbench-panel-empty">{t("modeling.explain.noFormula")}</p>
      ) : (
        <ol className="explain-list" aria-label={t("modeling.explain.formulaChain")}>
          {model.formulaChain.map((link) => (
            <li key={link.name}>
              <code>{link.name}</code>
              <span> = {link.formula ?? link.valueText}</span>
              {link.dependsOn.length > 0 ? <span className="mini-badge">{t("modeling.explain.dependencies", { names: link.dependsOn.join(", ") })}</span> : null}
            </li>
          ))}
        </ol>
      )}
      <h4 className="explain-heading">{t("modeling.explain.upstreamInputs")}</h4>
      {model.upstreamNodes.length === 0 ? (
        <p className="workbench-panel-empty">{t("modeling.explain.noUpstream")}</p>
      ) : (
        <ul className="explain-list" aria-label={t("modeling.explain.upstreamNodes")}>
          {model.upstreamNodes.map((node) => (
            <li key={node.id}>{node.name} <code>{node.id}</code></li>
          ))}
        </ul>
      )}
      <h4 className="explain-heading">{t("modeling.explain.contractClauses")}</h4>
      {model.contractClauses.length === 0 ? (
        <p className="workbench-panel-empty">{t("modeling.explain.noContract")}</p>
      ) : (
        <ul className="explain-list" aria-label={t("modeling.explain.contractClauses")}>
          {model.contractClauses.map((clause) => (
            <li key={`${clause.kind}-${clause.clauseId}`}>
              <span className="mini-badge">{clause.kind}</span> {clause.text}
            </li>
          ))}
        </ul>
      )}
      <h4 className="explain-heading">{t("modeling.explain.lineage")}</h4>
      {model.topoLineage.length === 0 ? (
        <p className="workbench-panel-empty">{t("modeling.explain.noLineage")}</p>
      ) : (
        <ul className="explain-list" aria-label={t("modeling.explain.lineage")}>
          {model.topoLineage.map((entry) => (
            <li key={`${entry.role}-${entry.topoRef}`}>
              <span className="topo-chip">{entry.topoRef}</span>
              <span className="mini-badge">{entry.role}</span>
              {entry.detail ? <span>{entry.detail}</span> : null}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
