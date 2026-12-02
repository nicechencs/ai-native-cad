import { useI18n } from "../../core/i18n/i18nContext.tsx";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { getCameraOrientation, subscribeCameraOrientation } from "./cameraOrientationStore.ts";
import {
  getBuiltInDisplayPresets,
  countHiddenEntities,
  countTranslucentEntities,
  getDisplayCategoryMeta,
  hasActiveDisplayOverrides,
  getViewPresetOptions,
  getVisualStyleOptions,
  type DisplayCategoryKey,
  type DisplayStatePreset,
  type SavedDisplayState,
  type ViewportDisplayState,
  type ViewPreset,
  type VisualStyle,
} from "../../core/viewport/displayState.ts";
import type { SectionCutState, SelectionTarget } from "../../types/scene.ts";
import type { MeasurementMode } from "../../utils/viewportMeasurement.ts";
import { CadIcon, type CadIconName } from "../../ui/icons/CadIcons.tsx";
import { ViewCube } from "./ViewCube.tsx";
import { TURN_LEFT_YAW, TURN_RIGHT_YAW } from "./viewOrientation.ts";

export interface ViewportHudOverlayProps {
  readonly viewportTab: "3d" | "drawing";
  readonly onApplyPreset: (preset: ViewPreset) => void;
  readonly onFitView: () => void;
  readonly onNormalToSelection?: () => void;
  readonly onZoomBy?: (factor: number) => void;
  readonly onRotateStep?: (deltaYaw: number) => void;
  readonly onOrbitBy?: (deltaYaw: number, deltaPitch: number) => void;
  readonly cameraOrientation: { readonly yaw: number; readonly pitch: number };
  readonly displayState: ViewportDisplayState;
  readonly onChangeVisualStyle: (style: VisualStyle) => void;
  readonly onToggleProjection: () => void;
  readonly onToggleCategory: (key: DisplayCategoryKey) => void;
  readonly onResetCategories: () => void;
  readonly onApplyDisplayPreset: (preset: DisplayStatePreset) => void;
  readonly savedDisplayStates?: readonly SavedDisplayState[];
  readonly onSaveDisplayState?: (name: string) => void;
  readonly onRestoreDisplayState?: (saved: SavedDisplayState) => void;
  readonly onDeleteDisplayState?: (id: string) => void;
  readonly availableSemanticTags?: readonly string[];
  readonly onSelectSemanticFilter?: (tag: string | null) => void;
  readonly onExitIsolate: () => void;
  readonly onShowAllEntities: () => void;
  readonly onClearAllOverrides: () => void;
  readonly selectedTarget: SelectionTarget;
  readonly measurementMode: MeasurementMode | null;
  readonly onExitMeasurement: () => void;
  readonly sectionCut: SectionCutState;
  readonly onChangeSectionCut: (next: SectionCutState) => void;
  readonly isAssembly: boolean;
  readonly explodeFactor: number;
  readonly onChangeExplodeFactor: (value: number) => void;
  readonly onExecuteCommand: (commandId: string) => void;
}

function visualStyleIcon(style: VisualStyle): CadIconName {
  switch (style) {
    case "shaded-edges":
      return "cube";
    case "shaded":
      return "shaded";
    case "translucent":
      return "translucent";
    case "wireframe":
      return "wireframe";
    case "hlr":
      return "drawing2d";
  }
}

/**
 * PTC Creo style In-Graphics Toolbar + ViewCube + Section/Explode sliders.
 * Selection filters now live permanently in TopBorderBar, and quick selection actions
 * live in the cursor-adjacent MiniToolbar — keeping the 3D viewport clean and unobstructed.
 */
export function ViewportHudOverlay({
  viewportTab,
  onApplyPreset,
  onFitView,
  onNormalToSelection,
  onZoomBy,
  onRotateStep,
  onOrbitBy,
  displayState,
  onChangeVisualStyle,
  onToggleProjection,
  onToggleCategory,
  onResetCategories,
  onApplyDisplayPreset,
  savedDisplayStates = [],
  onSaveDisplayState,
  onRestoreDisplayState,
  onDeleteDisplayState,
  availableSemanticTags = [],
  onSelectSemanticFilter,
  onExitIsolate,
  onShowAllEntities,
  onClearAllOverrides,
  selectedTarget,
  sectionCut,
  onChangeSectionCut,
  isAssembly,
  explodeFactor,
  onChangeExplodeFactor,
}: ViewportHudOverlayProps) {
  const { t, resolvedLocale } = useI18n();
  const cameraOrientation = useSyncExternalStore(subscribeCameraOrientation, getCameraOrientation, getCameraOrientation);
  const [openMenu, setOpenMenu] = useState<"style" | "visibility" | "camera" | null>(null);
  const [newStateName, setNewStateName] = useState("");
  const hudBarRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!openMenu) return;
    const handlePointerDown = (event: PointerEvent) => {
      if (hudBarRef.current && event.target instanceof Node && !hudBarRef.current.contains(event.target)) {
        setOpenMenu(null);
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpenMenu(null);
    };
    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [openMenu]);

  const visualStyles = useMemo(() => getVisualStyleOptions(resolvedLocale), [resolvedLocale]);
  const currentStyleMeta = visualStyles.find((item) => item.id === displayState.visualStyle) ?? visualStyles[0];
  const projectionLabel = t(`drawing.viewport.projection.${displayState.projection}`);
  const hiddenCount = countHiddenEntities(displayState);
  const translucentCount = countTranslucentEntities(displayState);
  const hasOverrides = hasActiveDisplayOverrides(displayState);

  if (viewportTab !== "3d") return null;

  return (
    <>
      {/* Top Floating Row: Centered Single-Line 3D Display Bar + Top-Right ViewCube */}
      <div className="viewport-top-hud-row">
        <div className="viewport-top-hud-spacer" aria-hidden="true" />

        <div ref={hudBarRef} className="viewport-igr-bar">
          <div
            className="viewport-hud-headsup"
            role="toolbar"
            aria-label={t("drawing.viewport.hud.region")}
          >
                {/* Visual Style & Named Display States (View Manager) */}
                <div className="hud-dropdown-anchor">
                  <button
                    type="button"
                    className={`hud-view-btn${openMenu === "style" ? " is-active" : ""}`}
                    aria-expanded={openMenu === "style"}
                    aria-haspopup="menu"
                    title={t("drawing.viewport.hud.styleTooltip", { style: currentStyleMeta.label })}
                    onClick={() => setOpenMenu((cur) => (cur === "style" ? null : "style"))}
                  >
                    <CadIcon name={visualStyleIcon(displayState.visualStyle)} size={13} />
                    <span>{currentStyleMeta.shortLabel}</span>
                    <CadIcon name="chevronDown" size={11} />
                  </button>

                  {openMenu === "style" && (
                    <div className="hud-popover-menu" role="menu" aria-label={t("drawing.viewport.hud.styleMenu")}>
                      <div className="hud-popover-section-title">{t("drawing.viewport.hud.styles")}</div>
                      {visualStyles.map((opt) => (
                        <button
                          key={opt.id}
                          type="button"
                          role="menuitemradio"
                          aria-checked={displayState.visualStyle === opt.id}
                          className={`hud-popover-item${displayState.visualStyle === opt.id ? " is-selected" : ""}`}
                          onClick={() => {
                            onChangeVisualStyle(opt.id);
                            setOpenMenu(null);
                          }}
                        >
                          <CadIcon name={visualStyleIcon(opt.id)} size={14} />
                          <div className="hud-popover-item-text">
                            <strong>{opt.label}</strong>
                            <span>{opt.description}</span>
                          </div>
                          {displayState.visualStyle === opt.id && <CadIcon name="check" size={13} />}
                        </button>
                      ))}
                      <div className="hud-popover-divider" role="separator" />
                      <div className="hud-popover-section-title">{t("drawing.viewport.hud.presets")}</div>
                      <div className="hud-preset-grid">
                        {getBuiltInDisplayPresets(resolvedLocale).map((preset) => (
                          <button
                            key={preset.id}
                            type="button"
                            className="hud-preset-chip"
                            onClick={() => {
                              onApplyDisplayPreset(preset);
                              setOpenMenu(null);
                            }}
                          >
                            {preset.name}
                          </button>
                        ))}
                      </div>
                      {onSaveDisplayState && (
                        <>
                          <div className="hud-popover-divider" role="separator" />
                          <div className="hud-popover-section-title">{t("drawing.viewport.hud.savedStates")}</div>
                          {savedDisplayStates.length > 0 && (
                            <div className="hud-saved-states-list">
                              {savedDisplayStates.map((saved) => (
                                <div key={saved.id} className="hud-saved-state-row">
                                  <button
                                    type="button"
                                    className="hud-saved-state-btn"
                                    onClick={() => {
                                      onRestoreDisplayState?.(saved);
                                      setOpenMenu(null);
                                    }}
                                  >
                                    <span>{saved.name}</span>
                                  </button>
                                  {onDeleteDisplayState && (
                                    <button
                                      type="button"
                                      className="icon-ghost-btn"
                                      aria-label={t("drawing.viewport.hud.deleteState", { name: saved.name })}
                                      onClick={() => onDeleteDisplayState(saved.id)}
                                    >
                                      <CadIcon name="close" size={11} />
                                    </button>
                                  )}
                                </div>
                              ))}
                            </div>
                          )}
                          <form
                            className="hud-save-state-form"
                            onSubmit={(event) => {
                              event.preventDefault();
                              const label = newStateName.trim() || t("drawing.viewport.hud.defaultState", { number: savedDisplayStates.length + 1 });
                              onSaveDisplayState(label);
                              setNewStateName("");
                            }}
                          >
                            <input
                              type="text"
                              className="hud-save-state-input"
                              placeholder={t("drawing.viewport.hud.statePlaceholder")}
                              aria-label={t("drawing.viewport.hud.stateName")}
                              value={newStateName}
                              onChange={(event) => setNewStateName(event.target.value)}
                            />
                            <button type="submit" className="hud-preset-chip">
                              {t("drawing.viewport.hud.save")}
                            </button>
                          </form>
                        </>
                      )}
                    </div>
                  )}
                </div>

                {/* Orthographic / Perspective Toggle */}
                <button
                  type="button"
                  className={`hud-view-btn${displayState.projection === "perspective" ? " is-active" : ""}`}
                  aria-pressed={displayState.projection === "perspective"}
                  title={t("drawing.viewport.hud.projectionTooltip", { projection: projectionLabel })}
                  onClick={() => {
                    setOpenMenu(null);
                    onToggleProjection();
                  }}
                >
                  <CadIcon
                    name={displayState.projection === "orthographic" ? "orthographic" : "perspective"}
                    size={13}
                  />
                  <span>{projectionLabel}</span>
                </button>

                {/* Visibility Categories & Semantic Filter */}
                <div className="hud-dropdown-anchor">
                  <button
                    type="button"
                    className={`hud-view-btn${openMenu === "visibility" ? " is-active" : ""}`}
                    aria-expanded={openMenu === "visibility"}
                    aria-haspopup="menu"
                    title={t("drawing.viewport.hud.visibilityTooltip")}
                    onClick={() => setOpenMenu((cur) => (cur === "visibility" ? null : "visibility"))}
                  >
                    <CadIcon name="layers" size={13} />
                    <span>{t("drawing.viewport.hud.layers")}</span>
                    <CadIcon name="chevronDown" size={11} />
                  </button>

                  {openMenu === "visibility" && (
                    <div className="hud-popover-menu hud-visibility-menu" role="menu" aria-label={t("drawing.viewport.hud.visibilityMenu")}>
                      <div className="hud-popover-header">
                        <span className="hud-popover-section-title">{t("drawing.viewport.hud.elements")}</span>
                        <button type="button" className="hud-link-btn" onClick={onResetCategories}>
                          {t("drawing.viewport.hud.reset")}
                        </button>
                      </div>
                      {getDisplayCategoryMeta(resolvedLocale).map((cat) => {
                        const checked = displayState.categories[cat.key];
                        return (
                          <label key={cat.key} className="hud-check-row" title={cat.description}>
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={() => onToggleCategory(cat.key)}
                            />
                            <CadIcon name={checked ? "eye" : "eyeOff"} size={13} />
                            <span>{cat.label}</span>
                          </label>
                        );
                      })}
                      {availableSemanticTags.length > 0 && onSelectSemanticFilter && (
                        <>
                          <div className="hud-popover-divider" role="separator" />
                          <div className="hud-popover-header">
                            <span className="hud-popover-section-title">{t("drawing.viewport.hud.filterTags")}</span>
                            {displayState.activeSemanticFilter && (
                              <button
                                type="button"
                                className="hud-link-btn"
                                onClick={() => onSelectSemanticFilter(null)}
                              >
                                {t("drawing.viewport.hud.clearFilter")}
                              </button>
                            )}
                          </div>
                          <div className="hud-semantic-tags">
                            {availableSemanticTags.slice(0, 10).map((tag) => {
                              const active = displayState.activeSemanticFilter === tag;
                              return (
                                <button
                                  key={tag}
                                  type="button"
                                  className={`hud-preset-chip${active ? " is-active" : ""}`}
                                  aria-pressed={active}
                                  onClick={() => onSelectSemanticFilter(active ? null : tag)}
                                >
                                  {tag}
                                </button>
                              );
                            })}
                          </div>
                        </>
                      )}
                      {hasOverrides && (
                        <>
                          <div className="hud-popover-divider" role="separator" />
                          <div className="hud-popover-footer">
                            <span className="hud-override-summary">
                              {[
                                hiddenCount > 0 ? t("drawing.viewport.hud.hiddenCount", { hiddenCount }) : "",
                                translucentCount > 0 ? t("drawing.viewport.hud.translucentCount", { translucentCount }) : "",
                                displayState.isolatedIds ? t("drawing.viewport.hud.isolateSelection") : "",
                              ].filter(Boolean).join(" · ")}
                            </span>
                            <button
                              type="button"
                              className="hud-link-btn"
                              onClick={() => {
                                onClearAllOverrides();
                                setOpenMenu(null);
                              }}
                            >
                              {t("drawing.viewport.hud.restoreAll")}
                            </button>
                          </div>
                        </>
                      )}
                    </div>
                  )}
                </div>

                <div className="hud-bar-divider" aria-hidden="true" />

                {/* Standard Camera Views */}
                <div className="hud-dropdown-anchor">
                  <button
                    type="button"
                    className={`hud-view-btn${openMenu === "camera" ? " is-active" : ""}`}
                    aria-expanded={openMenu === "camera"}
                    aria-haspopup="menu"
                    title={t("drawing.viewport.hud.cameraTooltip")}
                    onClick={() => setOpenMenu((cur) => (cur === "camera" ? null : "camera"))}
                  >
                    <CadIcon name="camera" size={13} />
                    <span>{t("drawing.viewport.hud.camera")}</span>
                    <CadIcon name="chevronDown" size={11} />
                  </button>

                  {openMenu === "camera" && (
                    <div className="hud-popover-menu hud-camera-menu is-align-right" role="menu" aria-label={t("drawing.viewport.hud.cameraMenu")}>
                      <div className="hud-popover-section-title">{t("drawing.viewport.hud.standardViews")}</div>
                      <div className="hud-preset-grid">
                        {getViewPresetOptions(resolvedLocale).map((preset) => (
                          <button
                            key={preset.id}
                            type="button"
                            className="hud-preset-chip"
                            title={preset.shortcut ? `${preset.label} (${preset.shortcut})` : preset.label}
                            onClick={() => {
                              onApplyPreset(preset.id);
                              setOpenMenu(null);
                            }}
                          >
                            {preset.shortLabel}
                          </button>
                        ))}
                      </div>
                      <div className="hud-popover-divider" role="separator" />
                      <div className="hud-popover-section-title">{t("drawing.viewport.hud.transform")}</div>
                      <div className="hud-camera-actions-row">
                        {onRotateStep && (
                          <>
                            <button
                              type="button"
                              className="hud-preset-chip"
                              title={t("drawing.viewport.hud.rotateLeftTooltip")}
                              onClick={() => onRotateStep(TURN_LEFT_YAW)}
                            >
                              <CadIcon name="rotateLeft" size={12} />
                              <span>{t("drawing.viewport.hud.rotateLeft")}</span>
                            </button>
                            <button
                              type="button"
                              className="hud-preset-chip"
                              title={t("drawing.viewport.hud.rotateRightTooltip")}
                              onClick={() => onRotateStep(TURN_RIGHT_YAW)}
                            >
                              <CadIcon name="rotateRight" size={12} />
                              <span>{t("drawing.viewport.hud.rotateRight")}</span>
                            </button>
                          </>
                        )}
                        {onZoomBy && (
                          <>
                            <button
                              type="button"
                              className="hud-preset-chip"
                              title={t("drawing.viewport.hud.zoomInTooltip")}
                              onClick={() => onZoomBy(1.25)}
                            >
                              <CadIcon name="zoomIn" size={12} />
                              <span>{t("drawing.viewport.zoomIn")}</span>
                            </button>
                            <button
                              type="button"
                              className="hud-preset-chip"
                              title={t("drawing.viewport.hud.zoomOutTooltip")}
                              onClick={() => onZoomBy(0.8)}
                            >
                              <CadIcon name="zoomOut" size={12} />
                              <span>{t("drawing.viewport.zoomOut")}</span>
                            </button>
                          </>
                        )}
                      </div>
                      <div className="hud-popover-divider" role="separator" />
                      <button
                        type="button"
                        role="menuitem"
                        className="hud-popover-item"
                        onClick={() => {
                          onFitView();
                          setOpenMenu(null);
                        }}
                      >
                        <CadIcon name="fitView" size={14} />
                        <div className="hud-popover-item-text">
                          <strong>{t("drawing.viewport.hud.fitTooltip")}</strong>
                          <span>{t("drawing.viewport.hud.fitHint")}</span>
                        </div>
                      </button>
                      {onNormalToSelection && (
                        <button
                          type="button"
                          role="menuitem"
                          className="hud-popover-item"
                          disabled={selectedTarget?.kind !== "face"}
                          onClick={() => {
                            onNormalToSelection();
                            setOpenMenu(null);
                          }}
                        >
                          <CadIcon name="normalTo" size={14} />
                          <div className="hud-popover-item-text">
                            <strong>{t("drawing.viewport.hud.normalTo")}</strong>
                            <span>{selectedTarget?.kind === "face" ? t("drawing.viewport.hud.normalToHint") : t("drawing.viewport.hud.selectPlane")}</span>
                          </div>
                        </button>
                      )}
                    </div>
                  )}
                </div>

                <button
                  type="button"
                  className="hud-view-btn"
                  title={t("drawing.viewport.hud.fitTooltip")}
                  onClick={() => {
                    setOpenMenu(null);
                    onFitView();
                  }}
                >
                  <CadIcon name="fitView" size={13} />
                  <span>{t("drawing.viewport.hud.fit")}</span>
                </button>

                <button
                  type="button"
                  className={`hud-view-btn${sectionCut.enabled ? " is-active" : ""}`}
                  aria-pressed={sectionCut.enabled}
                  aria-label={sectionCut.enabled ? t("drawing.viewport.hud.sectionOff") : t("drawing.viewport.hud.sectionOn")}
                  title={t("drawing.viewport.hud.sectionTooltip")}
                  onClick={() => {
                    setOpenMenu(null);
                    onChangeSectionCut({ ...sectionCut, enabled: !sectionCut.enabled });
                  }}
                >
                  <CadIcon name="sectionCut" size={13} />
                  <span>{t("drawing.viewport.hud.section")}</span>
                </button>

                {isAssembly && (
                  <button
                    type="button"
                    className={`hud-view-btn${explodeFactor > 0 ? " is-active" : ""}`}
                    aria-pressed={explodeFactor > 0}
                    title={t("drawing.viewport.hud.explodeTooltip")}
                    onClick={() => {
                      setOpenMenu(null);
                      onChangeExplodeFactor(explodeFactor > 0 ? 0 : 0.6);
                    }}
                  >
                    <CadIcon name="explode" size={13} />
                    <span>{t("drawing.viewport.hud.explode")}</span>
                  </button>
                )}

                {(hiddenCount > 0 || translucentCount > 0) && !displayState.isolatedIds && (
                  <>
                    <div className="hud-bar-divider" aria-hidden="true" />
                    <button
                      type="button"
                      className="hud-view-btn is-warning"
                      title={t("drawing.viewport.hud.showHiddenTooltip")}
                      onClick={() => {
                        setOpenMenu(null);
                        onShowAllEntities();
                      }}
                    >
                      <CadIcon name="eye" size={13} />
                      <span>
                        {hiddenCount > 0 ? t("drawing.viewport.hud.showAllCount", { count: hiddenCount }) : t("drawing.viewport.hud.translucentButton", { count: translucentCount })}
                      </span>
                    </button>
                  </>
                )}
              </div>
        </div>

        <div className="viewport-top-hud-right-slot">
          <ViewCube
            yaw={cameraOrientation.yaw}
            pitch={cameraOrientation.pitch}
            projection={displayState.projection}
            onApplyPreset={onApplyPreset}
            onFitView={onFitView}
            onToggleProjection={onToggleProjection}
            onRotateStep={onRotateStep}
            onOrbitBy={onOrbitBy}
          />
        </div>
      </div>

      {/* Isolate Mode Banner */}
      {viewportTab === "3d" && displayState.isolatedIds && (
        <div className="viewport-hud-isolate-banner" role="status">
          <CadIcon name="isolate" size={14} />
          <span>{t("drawing.viewport.hud.isolateStatus", { count: displayState.isolatedIds.length })}</span>
          <button
            type="button"
            className="hud-chip-close"
            onClick={onExitIsolate}
            title={t("drawing.viewport.hud.isolateExitTooltip")}
          >
            {t("drawing.viewport.hud.isolateExit")}
          </button>
        </div>
      )}

      {/* Section / Explode Sliders */}
      {viewportTab === "3d" && (sectionCut.enabled || (isAssembly && explodeFactor > 0)) && (
        <div className="viewport-hud-sliders">
          {sectionCut.enabled && (
            <div className="hud-slider-card" role="group" aria-label={t("drawing.viewport.hud.sectionControls")}>
              <CadIcon name="sectionCut" size={14} />
              <span className="hud-slider-title">{t("drawing.viewport.hud.section")}</span>
              <select
                className="hud-mini-select"
                aria-label={t("drawing.viewport.hud.sectionAxis")}
                value={sectionCut.axis}
                onChange={(event) => {
                  const val = event.target.value;
                  onChangeSectionCut({
                    ...sectionCut,
                    axis: val === "X" ? "X" : val === "Y" ? "Y" : "Z",
                  });
                }}
              >
                <option value="Z">{t("drawing.viewport.hud.axis", { axis: "Z" })}</option>
                <option value="Y">{t("drawing.viewport.hud.axis", { axis: "Y" })}</option>
                <option value="X">{t("drawing.viewport.hud.axis", { axis: "X" })}</option>
              </select>
              <button
                type="button"
                className={`icon-ghost-btn${sectionCut.flip ? " is-active" : ""}`}
                aria-pressed={Boolean(sectionCut.flip)}
                title={t("drawing.viewport.hud.sectionFlipTooltip")}
                aria-label={t("drawing.viewport.hud.sectionFlip")}
                onClick={() => onChangeSectionCut({ ...sectionCut, flip: !sectionCut.flip })}
              >
                <CadIcon name="flip" size={13} />
              </button>
              <input
                type="range"
                min={0.05}
                max={0.95}
                step={0.02}
                value={sectionCut.ratio}
                aria-label={t("drawing.viewport.hud.sectionDepth")}
                onChange={(event) =>
                  onChangeSectionCut({ ...sectionCut, ratio: Number(event.target.value) })
                }
              />
              <span className="hud-slider-val tabular-nums">{Math.round(sectionCut.ratio * 100)}%</span>
              <button
                type="button"
                className="icon-ghost-btn"
                title={t("drawing.viewport.hud.sectionClose")}
                aria-label={t("drawing.viewport.hud.sectionClose")}
                onClick={() => onChangeSectionCut({ ...sectionCut, enabled: false })}
              >
                <CadIcon name="close" size={12} />
              </button>
            </div>
          )}

          {isAssembly && explodeFactor > 0 && (
            <div className="hud-slider-card" role="group" aria-label={t("drawing.viewport.hud.explodeControls")}>
              <CadIcon name="explode" size={14} />
              <span className="hud-slider-title">{t("drawing.viewport.hud.explode")}</span>
              <input
                type="range"
                min={0}
                max={1}
                step={0.05}
                value={explodeFactor}
                aria-label={t("drawing.viewport.hud.explodeFactor")}
                onChange={(event) => onChangeExplodeFactor(Number(event.target.value))}
              />
              <span className="hud-slider-val tabular-nums">{Math.round(explodeFactor * 100)}%</span>
              <button
                type="button"
                className="icon-ghost-btn"
                aria-label={t("drawing.viewport.hud.explodeReset")}
                onClick={() => onChangeExplodeFactor(0)}
              >
                <CadIcon name="close" size={12} />
              </button>
            </div>
          )}
        </div>
      )}
    </>
  );
}
