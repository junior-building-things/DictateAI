import { useEffect, useState, type ReactNode } from "react";
import {
  Apple,
  AudioLines,
  BrainCircuit,
  FileArchive,
  KeyRound,
  Loader2,
  PenLine,
  RefreshCw,
} from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "../../lib/utils";
import { Dropdown, ProviderLogo } from "../../components/Dropdown";
import {
  appleFmAvailability,
  type AppleFmAvailability,
  getSetting,
  saveSetting,
  validateAlibabaApiKey,
  validateCerebrasApiKey,
  validateDeepgramApiKey,
  validateGeminiApiKey,
  validateGoogleSpeechConfig,
  validateGroqApiKey,
  validateOpenAiApiKey,
} from "../../lib/commands";
import {
  getRewriteModelOptions,
  getSpeechModelOptions,
  rewriteModelLabelToSetting,
  rewriteModelSupportsThinking,
  rewriteProviderOptions,
  speechProviderOptions,
  speechModelLabelToSetting,
  WHISPER_LOCAL_MODEL_ID,
  THINKING_LEVELS,
  type RewriteProvider,
  type SpeechProvider,
  type ThinkingLevel,
} from "../../lib/modelCatalog";
import LocalModelCard from "../../components/LocalModelCard";
import { useI18n } from "../../lib/i18n";
import { useAppStore } from "../../lib/store";

const ALIBABA_BASE_URL = "https://dashscope-intl.aliyuncs.com/compatible-mode/v1";

const THINKING_LEVEL_LABEL_KEYS = {
  minimal: "thinkingLevelMinimal",
  low: "thinkingLevelLow",
  medium: "thinkingLevelMedium",
  high: "thinkingLevelHigh",
} as const;
const SETTINGS_CHANGED_EVENT = "dictateai-settings-changed";

function emitSettingsChanged() {
  window.dispatchEvent(new Event(SETTINGS_CHANGED_EVENT));
}

/**
 * Settings → Models. Matches the design file's `models:` panel:
 *   Group "Speech":  model dropdown row + per-provider key row.
 *   Group "Rewrite": model dropdown row + per-provider key row.
 *
 * Model dropdowns show a colored provider logo on the left and
 * "Provider — model" as the label. Key rows render either an
 * API-key input + Save button, or a local-model card (for NVIDIA
 * Parakeet, or Apple FM on the rewrite side).
 */
export const Models = () => {
  const { t } = useI18n();
  const { models, setModels } = useAppStore();
  const [deepgramKey, setDeepgramKey] = useState("");
  const [googleSpeechKey, setGoogleSpeechKey] = useState("");
  const [googleProjectId, setGoogleProjectId] = useState("");
  const [googleRegion, setGoogleRegion] = useState("us");
  const [geminiKey, setGeminiKey] = useState("");
  const [alibabaKey, setAlibabaKey] = useState("");
  const [openAiKey, setOpenAiKey] = useState("");
  const [groqKey, setGroqKey] = useState("");
  const [cerebrasKey, setCerebrasKey] = useState("");
  /**
   * Separate Groq key for the speech path. Users explicitly asked for
   * speech + rewrite to be configurable independently (different
   * accounts / billing buckets). Stored under `speech_groq_api_key`,
   * distinct from the rewrite-side `groq_api_key`.
   */
  const [speechGroqKey, setSpeechGroqKey] = useState("");
  const [thinkingLevel, setThinkingLevel] = useState<ThinkingLevel>("minimal");
  const [action, setAction] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    const load = async () => {
      const [d, gs, gp, gr, g, a, o, q, c, sq, tl] = await Promise.all([
        getSetting("speech_deepgram_api_key").catch(() => ""),
        getSetting("speech_google_api_key").catch(() => ""),
        getSetting("speech_google_project_id").catch(() => ""),
        getSetting("speech_google_region").catch(() => "us"),
        getSetting("gemini_api_key").catch(() => ""),
        getSetting("alibaba_api_key").catch(() => ""),
        getSetting("speech_openai_api_key").catch(() => ""),
        getSetting("groq_api_key").catch(() => ""),
        getSetting("cerebras_api_key").catch(() => ""),
        getSetting("speech_groq_api_key").catch(() => ""),
        getSetting("rewrite_thinking_level").catch(() => "minimal"),
      ]);
      if (!active) return;
      setDeepgramKey(d);
      setGoogleSpeechKey(gs);
      setGoogleProjectId(gp);
      setGoogleRegion(gr || "us");
      setGeminiKey(g);
      setAlibabaKey(a);
      setOpenAiKey(o);
      setGroqKey(q);
      setCerebrasKey(c);
      setSpeechGroqKey(sq);
      setThinkingLevel(
        (THINKING_LEVELS as ReadonlyArray<string>).includes(tl)
          ? (tl as ThinkingLevel)
          : "minimal",
      );
    };
    void load();
    return () => {
      active = false;
    };
  }, []);

  // ---- Speech-model dropdown: flatten all providers' options into one list.
  type SpeechOpt = { value: string; provider: SpeechProvider; model: string };
  const speechFlat: SpeechOpt[] = speechProviderOptions.flatMap((provider) =>
    getSpeechModelOptions(provider).map((option) => ({
      value: `${provider}::${option.setting}`,
      provider,
      model: option.label,
    })),
  );
  const speechSetting = speechModelLabelToSetting(models.speechProvider, models.speechModel);
  const speechValue = `${models.speechProvider}::${speechSetting}`;
  const speechSelected =
    speechFlat.find((option) => option.value === speechValue) ?? speechFlat[0];

  const selectSpeechModel = async (compositeValue: string) => {
    const [provider, ...rest] = compositeValue.split("::");
    const setting = rest.join("::");
    const option = getSpeechModelOptions(provider as SpeechProvider).find(
      (entry) => entry.setting === setting,
    );
    if (!option) return;
    await setModels({
      speechProvider: provider as SpeechProvider,
      speechModel: option.label,
    });
  };

  // ---- Rewrite-model dropdown
  type RewriteOpt = { value: string; provider: RewriteProvider; model: string };
  const rewriteFlat: RewriteOpt[] = rewriteProviderOptions.flatMap((provider) =>
    getRewriteModelOptions(provider).map((option) => ({
      value: `${provider}::${option.setting}`,
      provider,
      model: option.label,
    })),
  );
  const rewriteValue = `${models.rewriteProvider}::${rewriteModelLabelToSetting(
    models.rewriteProvider,
    models.rewriteModel,
  )}`;
  const rewriteSelected =
    rewriteFlat.find((option) => option.value === rewriteValue) ?? rewriteFlat[0];

  const selectRewriteModel = async (compositeValue: string) => {
    const [provider, ...rest] = compositeValue.split("::");
    const setting = rest.join("::");
    const option = getRewriteModelOptions(provider as RewriteProvider).find(
      (entry) => entry.setting === setting,
    );
    if (!option) return;
    await setModels({
      rewriteProvider: provider as RewriteProvider,
      rewriteModel: option.label,
    });
  };

  // ---- Thinking level: Gemini 3.x only, so the row hides for every other
  // rewrite model rather than showing a control that does nothing.
  const showThinkingLevel = rewriteModelSupportsThinking(
    rewriteModelLabelToSetting(models.rewriteProvider, models.rewriteModel),
  );

  const selectThinkingLevel = async (next: ThinkingLevel) => {
    setThinkingLevel(next);
    await saveSetting("rewrite_thinking_level", next);
    emitSettingsChanged();
  };

  // ---- Validation handlers ---------------------------------------------
  const runAction = async (key: string, work: () => Promise<void>) => {
    setAction(key);
    try {
      await work();
    } catch (error) {
      toast.error(errorMessage(error, t("unableToSaveProviderSettings")));
    } finally {
      setAction(null);
    }
  };
  const saveDeepgram = () =>
    runAction("save-deepgram", async () => {
      const k = deepgramKey.trim();
      if (!k) throw new Error(t("enterDeepgramApiKeyFirst"));
      await validateDeepgramApiKey(k);
      await saveSetting("speech_deepgram_api_key", k);
      emitSettingsChanged();
      toast.info(t("deepgramKeyValidatedAndSaved"));
    });
  const saveGoogleSpeech = () =>
    runAction("save-google-speech", async () => {
      const k = googleSpeechKey.trim();
      const p = googleProjectId.trim();
      const r = googleRegion.trim() || "us";
      if (!k) throw new Error(t("enterGoogleSpeechApiKeyFirst"));
      if (!p) throw new Error(t("enterGoogleProjectIdFirst"));
      await validateGoogleSpeechConfig(k, p, r);
      await Promise.all([
        saveSetting("speech_google_api_key", k),
        saveSetting("speech_google_project_id", p),
        saveSetting("speech_google_region", r),
      ]);
      setGoogleRegion(r);
      emitSettingsChanged();
      toast.info(t("googleSpeechSettingsValidatedAndSaved"));
    });
  const saveGemini = () =>
    runAction("save-gemini", async () => {
      const k = geminiKey.trim();
      if (!k) throw new Error(t("enterGeminiApiKeyFirst"));
      await validateGeminiApiKey(k, "gemini-3.5-flash-lite");
      await saveSetting("gemini_api_key", k);
      emitSettingsChanged();
      toast.info(t("geminiKeyValidatedAndSaved"));
    });
  const saveAlibaba = () =>
    runAction("save-alibaba", async () => {
      const k = alibabaKey.trim();
      if (!k) throw new Error(t("enterAlibabaApiKeyFirst"));
      await validateAlibabaApiKey(k);
      await Promise.all([
        saveSetting("alibaba_api_key", k),
        saveSetting("alibaba_base_url", ALIBABA_BASE_URL),
      ]);
      emitSettingsChanged();
      toast.info(t("alibabaKeyValidatedAndSaved"));
    });
  const saveOpenAi = () =>
    runAction("save-openai", async () => {
      const k = openAiKey.trim();
      if (!k) throw new Error(t("enterOpenAiApiKeyFirst"));
      await validateOpenAiApiKey(k);
      await saveSetting("speech_openai_api_key", k);
      emitSettingsChanged();
      toast.info(t("openAiKeyValidatedAndSaved"));
    });
  const saveGroq = () =>
    runAction("save-groq", async () => {
      const k = groqKey.trim();
      if (!k) throw new Error(t("enterGroqApiKeyFirst"));
      await validateGroqApiKey(k);
      await saveSetting("groq_api_key", k);
      emitSettingsChanged();
      toast.info(t("groqKeyValidatedAndSaved"));
    });
  const saveSpeechGroq = () =>
    runAction("save-speech-groq", async () => {
      const k = speechGroqKey.trim();
      if (!k) throw new Error(t("enterGroqApiKeyFirst"));
      await validateGroqApiKey(k);
      await saveSetting("speech_groq_api_key", k);
      emitSettingsChanged();
      toast.info(t("groqSpeechKeyValidatedAndSaved"));
    });
  const saveCerebras = () =>
    runAction("save-cerebras", async () => {
      const k = cerebrasKey.trim();
      if (!k) throw new Error(t("enterCerebrasApiKeyFirst"));
      await validateCerebrasApiKey(k);
      await saveSetting("cerebras_api_key", k);
      emitSettingsChanged();
      toast.info(t("cerebrasKeyValidatedAndSaved"));
    });

  return (
    <div>
      {/* ============ SPEECH ============ */}
      <div className="s-group">
        <div className="s-group-head">
          <div className="title-wrap">
            <span className="title">{t("speechLabel")}</span>
          </div>
          <div className="bar" />
        </div>

        <div className="s-row">
          <div className="s-icon">
            <AudioLines strokeWidth={2} />
          </div>
          <div className="s-body">
            <div className="s-label">{t("speechModelTitle")}</div>
            <div className="s-desc">{t("speechModelDescription")}</div>
          </div>
          <div className="s-control">
            <Dropdown<string>
              value={speechValue}
              minWidth={260}
              options={speechFlat.map((option) => ({
                value: option.value,
                label: `${option.provider} — ${option.model}`,
                leading: <ProviderLogo provider={option.provider} />,
              }))}
              onChange={(value) => void selectSpeechModel(value)}
              renderTriggerLabel={(option) => (
                <>
                  {option.leading}
                  <span className="dropdown-label">
                    {speechSelected.provider} — {speechSelected.model}
                  </span>
                </>
              )}
            />
          </div>
        </div>

        {speechSetting === WHISPER_LOCAL_MODEL_ID ? (
          <div className="s-row">
            <div className="s-icon"><FileArchive strokeWidth={2} /></div>
            <div className="s-body">
              <div className="s-label">{t("packageLabel")}</div>
              <div className="s-desc">{t("whisperSizeDesc")}</div>
            </div>
            <div className="s-control">
              <LocalModelCard modelId={WHISPER_LOCAL_MODEL_ID} />
            </div>
          </div>
        ) : <SpeechKeyRow
          provider={models.speechProvider}
          deepgramKey={deepgramKey}
          setDeepgramKey={setDeepgramKey}
          googleSpeechKey={googleSpeechKey}
          setGoogleSpeechKey={setGoogleSpeechKey}
          googleProjectId={googleProjectId}
          setGoogleProjectId={setGoogleProjectId}
          googleRegion={googleRegion}
          setGoogleRegion={setGoogleRegion}
          openAiKey={openAiKey}
          setOpenAiKey={setOpenAiKey}
          alibabaKey={alibabaKey}
          setAlibabaKey={setAlibabaKey}
          speechGroqKey={speechGroqKey}
          setSpeechGroqKey={setSpeechGroqKey}
          action={action}
          saveDeepgram={saveDeepgram}
          saveGoogleSpeech={saveGoogleSpeech}
          saveOpenAi={saveOpenAi}
          saveAlibaba={saveAlibaba}
          saveSpeechGroq={saveSpeechGroq}
        />}
      </div>

      {/* ============ REWRITE ============ */}
      <div className="s-group">
        <div className="s-group-head">
          <div className="title-wrap">
            <span className="title">{t("rewriteLabel")}</span>
          </div>
          <div className="bar" />
        </div>

        <div className="s-row">
          <div className="s-icon">
            <PenLine strokeWidth={2} />
          </div>
          <div className="s-body">
            <div className="s-label">{t("rewriteModelTitle")}</div>
            <div className="s-desc">{t("rewriteModelDescription")}</div>
          </div>
          <div className="s-control">
            <Dropdown<string>
              value={rewriteValue}
              minWidth={260}
              options={rewriteFlat.map((option) => ({
                value: option.value,
                label: `${option.provider} — ${option.model}`,
                leading: <ProviderLogo provider={option.provider} />,
              }))}
              onChange={(value) => void selectRewriteModel(value)}
              renderTriggerLabel={(option) => (
                <>
                  {option.leading}
                  <span className="dropdown-label">
                    {rewriteSelected.provider} — {rewriteSelected.model}
                  </span>
                </>
              )}
            />
          </div>
        </div>

        {showThinkingLevel ? (
          <div className="s-row">
            <div className="s-icon">
              <BrainCircuit strokeWidth={2} />
            </div>
            <div className="s-body">
              <div className="s-label">{t("thinkingLevelTitle")}</div>
              <div className="s-desc">{t("thinkingLevelDescription")}</div>
            </div>
            <div className="s-control">
              <Dropdown<ThinkingLevel>
                value={thinkingLevel}
                minWidth={260}
                options={THINKING_LEVELS.map((level) => ({
                  value: level,
                  label: t(THINKING_LEVEL_LABEL_KEYS[level]),
                }))}
                onChange={(value) => void selectThinkingLevel(value)}
              />
            </div>
          </div>
        ) : null}

        <RewriteKeyRow
          provider={models.rewriteProvider}
          openAiKey={openAiKey}
          setOpenAiKey={setOpenAiKey}
          geminiKey={geminiKey}
          setGeminiKey={setGeminiKey}
          alibabaKey={alibabaKey}
          setAlibabaKey={setAlibabaKey}
          groqKey={groqKey}
          setGroqKey={setGroqKey}
          cerebrasKey={cerebrasKey}
          setCerebrasKey={setCerebrasKey}
          action={action}
          saveGemini={saveGemini}
          saveAlibaba={saveAlibaba}
          saveOpenAi={saveOpenAi}
          saveGroq={saveGroq}
          saveCerebras={saveCerebras}
        />
      </div>
    </div>
  );
};

// ---- Single-line key row (API key input + Save button) -----------------
function KeyRow({
  label,
  description,
  placeholder,
  value,
  onChange,
  busy,
  onSave,
}: {
  label: string;
  description?: ReactNode;
  placeholder: string;
  value: string;
  onChange: (next: string) => void;
  busy?: boolean;
  onSave: () => void;
}) {
  const { t } = useI18n();
  return (
    <div className="s-row">
      <div className="s-icon">
        <KeyRound strokeWidth={2} />
      </div>
      <div className="s-body">
        <div className="s-label">{label}</div>
        {description ? <div className="s-desc">{description}</div> : null}
      </div>
      <div className="s-control">
        <div className="field-row">
          <input
            type="password"
            value={value}
            placeholder={placeholder}
            onChange={(event) => onChange(event.target.value)}
            className="s-input pw"
          />
          <button type="button" className="btn" onClick={onSave} disabled={busy}>
            {busy ? <Loader2 size={13} strokeWidth={2} className="animate-spin" /> : null}
            {t("verifyBtnLabel")}
          </button>
        </div>
      </div>
    </div>
  );
}

function ParakeetPackage() {
  const { t } = useI18n();
  return (
    <div className="s-row">
      <div className="s-icon">
        <FileArchive strokeWidth={2} />
      </div>
      <div className="s-body">
        <div className="s-label">{t("packageLabel")}</div>
        <div className="s-desc">{t("parakeetSizeDesc")}</div>
      </div>
      <div className="s-control">
        <LocalModelCard modelId="parakeet-tdt-0.6b-v3-int8" />
      </div>
    </div>
  );
}

function SpeechKeyRow(props: {
  provider: SpeechProvider;
  deepgramKey: string;
  setDeepgramKey: (v: string) => void;
  googleSpeechKey: string;
  setGoogleSpeechKey: (v: string) => void;
  googleProjectId: string;
  setGoogleProjectId: (v: string) => void;
  googleRegion: string;
  setGoogleRegion: (v: string) => void;
  openAiKey: string;
  setOpenAiKey: (v: string) => void;
  alibabaKey: string;
  setAlibabaKey: (v: string) => void;
  speechGroqKey: string;
  setSpeechGroqKey: (v: string) => void;
  action: string | null;
  saveDeepgram: () => Promise<void>;
  saveGoogleSpeech: () => Promise<void>;
  saveOpenAi: () => Promise<void>;
  saveAlibaba: () => Promise<void>;
  saveSpeechGroq: () => Promise<void>;
}) {
  const { t } = useI18n();
  switch (props.provider) {
    case "NVIDIA":
      return <ParakeetPackage />;
    case "Deepgram":
      return (
        <KeyRow
          label={t("deepgramApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="dg_..."
          value={props.deepgramKey}
          onChange={props.setDeepgramKey}
          busy={props.action === "save-deepgram"}
          onSave={() => void props.saveDeepgram()}
        />
      );
    case "OpenAI":
      return (
        <KeyRow
          label={t("openAiApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="sk-..."
          value={props.openAiKey}
          onChange={props.setOpenAiKey}
          busy={props.action === "save-openai"}
          onSave={() => void props.saveOpenAi()}
        />
      );
    case "Alibaba":
      return (
        <KeyRow
          label={t("alibabaApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="sk-..."
          value={props.alibabaKey}
          onChange={props.setAlibabaKey}
          busy={props.action === "save-alibaba"}
          onSave={() => void props.saveAlibaba()}
        />
      );
    case "Groq":
      return (
        <KeyRow
          label={t("groqApiKeyLabel")}
          description={t("speechGroqKeychainDesc")}
          placeholder="gsk_..."
          value={props.speechGroqKey}
          onChange={props.setSpeechGroqKey}
          busy={props.action === "save-speech-groq"}
          onSave={() => void props.saveSpeechGroq()}
        />
      );
  }
}

function RewriteKeyRow(props: {
  provider: RewriteProvider;
  openAiKey: string;
  setOpenAiKey: (v: string) => void;
  geminiKey: string;
  setGeminiKey: (v: string) => void;
  alibabaKey: string;
  setAlibabaKey: (v: string) => void;
  groqKey: string;
  setGroqKey: (v: string) => void;
  cerebrasKey: string;
  setCerebrasKey: (v: string) => void;
  action: string | null;
  saveGemini: () => Promise<void>;
  saveAlibaba: () => Promise<void>;
  saveOpenAi: () => Promise<void>;
  saveGroq: () => Promise<void>;
  saveCerebras: () => Promise<void>;
}) {
  const { t } = useI18n();
  switch (props.provider) {
    case "Apple":
      return <AppleFmRow />;
    case "Cerebras":
      return (
        <KeyRow
          label={t("cerebrasApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="csk-..."
          value={props.cerebrasKey}
          onChange={props.setCerebrasKey}
          busy={props.action === "save-cerebras"}
          onSave={() => void props.saveCerebras()}
        />
      );
    case "OpenAI":
      return (
        <KeyRow
          label={t("openAiApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="sk-..."
          value={props.openAiKey}
          onChange={props.setOpenAiKey}
          busy={props.action === "save-openai"}
          onSave={() => void props.saveOpenAi()}
        />
      );
    case "Google":
      return (
        <KeyRow
          label={t("geminiApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="AIza..."
          value={props.geminiKey}
          onChange={props.setGeminiKey}
          busy={props.action === "save-gemini"}
          onSave={() => void props.saveGemini()}
        />
      );
    case "Alibaba":
      return (
        <KeyRow
          label={t("alibabaApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="sk-..."
          value={props.alibabaKey}
          onChange={props.setAlibabaKey}
          busy={props.action === "save-alibaba"}
          onSave={() => void props.saveAlibaba()}
        />
      );
    case "Groq":
      return (
        <KeyRow
          label={t("groqApiKeyLabel")}
          description={t("keychainDesc")}
          placeholder="gsk_..."
          value={props.groqKey}
          onChange={props.setGroqKey}
          busy={props.action === "save-groq"}
          onSave={() => void props.saveGroq()}
        />
      );
  }
}

// ---- Apple FM status row ------------------------------------------------
function AppleFmRow() {
  const { t } = useI18n();
  const [status, setStatus] = useState<AppleFmAvailability | null>(null);
  const [checking, setChecking] = useState(false);

  const refresh = async () => {
    setChecking(true);
    try {
      setStatus(await appleFmAvailability());
    } catch {
      setStatus("unavailable");
    } finally {
      setChecking(false);
    }
  };

  useEffect(() => {
    void refresh();
  }, []);

  const { headline, detail, mint } = describeAppleFmStatus(status, t);

  // Hide the status pill when the model is fully ready — design only
  // surfaces it when there's something the user needs to act on.
  const showStatusPill = status !== null && status !== "available";

  return (
    <div className="s-row">
      <div className="s-icon">
        <Apple strokeWidth={2} />
      </div>
      <div className="s-body">
        <div className="s-label" style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          {t("appleFmTitle")}
          {showStatusPill && (
            <span
              className="mono-label"
              style={{
                fontSize: "9.5px",
                padding: "2px 8px",
                borderRadius: "999px",
                background: mint ? "var(--ai-soft)" : "var(--bg-elev-3)",
                border: mint
                  ? "1px solid oklch(0.65 0.17 var(--ai-h) / 0.3)"
                  : "1px solid var(--hairline)",
                color: mint ? "var(--ai)" : "var(--text-muted)",
              }}
            >
              {headline}
            </span>
          )}
        </div>
        <div className="s-desc">{detail}</div>
      </div>
      <div className="s-control">
        <button type="button" className="btn" onClick={() => void refresh()} disabled={checking}>
          {checking ? (
            <Loader2 size={13} strokeWidth={2} className="animate-spin" />
          ) : (
            <RefreshCw size={13} strokeWidth={2} />
          )}
          {checking ? t("checkingBtnLabel") : t("recheckBtnLabel")}
        </button>
      </div>
    </div>
  );
}

function describeAppleFmStatus(
  status: AppleFmAvailability | null,
  t: (key: any) => string
): {
  headline: string;
  detail: string;
  mint: boolean;
} {
  switch (status) {
    case "available":
      return {
        headline: t("appleFmStatusReady"),
        detail: t("appleFmReadyDesc"),
        mint: true,
      };
    case "unavailable":
      return {
        headline: t("appleFmStatusNotReady"),
        detail: t("appleFmNotReadyDesc"),
        mint: false,
      };
    case "not-built":
      return {
        headline: t("appleFmStatusHelperMissing"),
        detail: t("appleFmHelperMissingDesc"),
        mint: false,
      };
    case "unsupported":
      return {
        headline: t("appleFmStatusMacOsOnly"),
        detail: t("appleFmUnsupportedDesc"),
        mint: false,
      };
    case null:
      return {
        headline: t("appleFmStatusChecking"),
        detail: t("appleFmCheckingDesc"),
        mint: false,
      };
  }
}
