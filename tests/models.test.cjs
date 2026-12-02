const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const React = require("react");
const { renderToStaticMarkup } = require("react-dom/server");
const ts = require("typescript");

function load(relativePath, overrides = {}) {
  const source = readFileSync(path.join(__dirname, relativePath), "utf8");
  const compiled = ts.transpileModule(source, {
    compilerOptions: {
      module: ts.ModuleKind.CommonJS,
      target: ts.ScriptTarget.ES2022,
      jsx: ts.JsxEmit.ReactJSX,
    },
  }).outputText;
  const context = {
    exports: {},
    require: (name) => overrides[name] ?? require(name),
  };
  vm.runInNewContext(compiled, context);
  return context.exports;
}

const catalog = load("../src/lib/modelCatalog.ts");
const controls = load("../src/components/Dropdown.tsx");

test("Cerebras Qwen is a rewrite-only model and survives stored-setting normalization", () => {
  assert(catalog.rewriteProviderOptions.includes("Cerebras"));
  assert(!catalog.speechProviderOptions.includes("Cerebras"));
  assert.equal(catalog.normalizeRewriteProvider(undefined, "qwen-3.8-27b"), "Cerebras");
  assert.equal(catalog.rewriteModelSettingToLabel("Cerebras", "qwen-3.8-27b"), "qwen-3.8-27b");
  assert.equal(catalog.rewriteModelLabelToSetting("Cerebras", "qwen-3.8-27b"), "qwen-3.8-27b");
  assert.equal(catalog.rewriteModelSupportsThinking("qwen-3.8-27b"), false);
});

test("local Whisper has a distinct speech setting and survives normalization", () => {
  assert.equal(catalog.normalizeSpeechProvider(undefined, catalog.WHISPER_LOCAL_MODEL_ID), "OpenAI");
  const label = catalog.speechModelSettingToLabel("OpenAI", catalog.WHISPER_LOCAL_MODEL_ID);
  assert.equal(label, "whisper-large-v3-turbo");
  assert.equal(catalog.speechModelLabelToSetting("OpenAI", label), catalog.WHISPER_LOCAL_MODEL_ID);
  assert.equal(catalog.DEFAULT_SPEECH_PROVIDER, "Groq");
  assert.equal(catalog.defaultSpeechModel(), "whisper-large-v3");
});

test("Alibaba is rewrite-only and old speech selections normalize to Groq Whisper", () => {
  assert(!catalog.speechProviderOptions.includes("Alibaba"));
  assert(catalog.rewriteProviderOptions.includes("Alibaba"));
  for (const setting of ["qwen3-asr-flash", "alibaba-qwen3-asr-flash"]) {
    const provider = catalog.normalizeSpeechProvider("Alibaba", setting);
    assert.equal(provider, "Groq");
    assert.equal(catalog.speechModelSettingToLabel(provider, setting), "whisper-large-v3-turbo");
  }
});

test("Whisper package copy matches Parakeet's short disk-size format", () => {
  const translations = readFileSync(path.join(__dirname, "../src/lib/i18n.tsx"), "utf8");
  assert(translations.includes('whisperSizeDesc: "1.6 GB on disk."'));
});

// Render the real page and dropdowns with only app state and desktop services replaced.
function screen(initialModels = {}) {
  const models = {
    speechProvider: catalog.DEFAULT_SPEECH_PROVIDER,
    speechModel: catalog.defaultSpeechModel(catalog.DEFAULT_SPEECH_PROVIDER),
    rewriteProvider: catalog.DEFAULT_REWRITE_PROVIDER,
    rewriteModel: catalog.defaultRewriteModel(catalog.DEFAULT_REWRITE_PROVIDER),
    ...initialModels,
  };
  const dropdowns = [];
  const { Models } = load("../src/app/pages/Models.tsx", {
    "../../components/Dropdown": {
      ...controls,
      Dropdown: (props) => {
        dropdowns.push(props);
        return React.createElement(controls.Dropdown, props);
      },
    },
    "../../lib/commands": {},
    "../../lib/utils": load("../src/lib/utils.ts"),
    "../../lib/modelCatalog": catalog,
    "../../components/LocalModelCard": {
      __esModule: true,
      default: (props) => React.createElement("span", { "data-local-model": props.modelId }),
    },
    "../../lib/i18n": { useI18n: () => ({ t: (key) => key }) },
    "../../lib/store": {
      useAppStore: () => ({
        models,
        setModels: async (updates) => Object.assign(models, updates),
      }),
    },
  });
  return {
    models,
    dropdowns,
    render: () => {
      dropdowns.length = 0;
      return renderToStaticMarkup(React.createElement(Models));
    },
  };
}

function homeMarkup(models) {
  const { Dashboard } = load("../src/app/pages/Dashboard.tsx", {
    "react-router": { useNavigate: () => () => {} },
    "../../lib/commands": {},
    "../../lib/modelCatalog": catalog,
    "../../lib/ui": {},
    "../../lib/i18n": { useI18n: () => ({ t: (key) => key }) },
    "../../lib/store": {
      useAppStore: () => ({
        models,
        history: [],
        hotkeySettings: { hotkey: "Right Option", mode: "hold" },
        setHotkeySettings: async () => {},
      }),
    },
  });
  return renderToStaticMarkup(React.createElement(Dashboard));
}

test("Home shows selected local Whisper instead of OpenAI's cloud default", () => {
  const app = screen({
    speechProvider: "OpenAI",
    speechModel: "whisper-large-v3-turbo",
    rewriteProvider: "Cerebras",
    rewriteModel: "qwen-3.8-27b",
  });
  const markup = homeMarkup(app.models);
  assert(markup.includes('speechLabel<span class="v">whisper-large-v3-turbo</span>'));
  assert(!markup.includes("gpt-transcribe"));
});

test("Cerebras selection shows its own key field, not Groq or Alibaba", () => {
  const app = screen({
    speechProvider: "NVIDIA",
    speechModel: catalog.PARAKEET_V3_LOCAL_MODEL_ID,
    rewriteProvider: "Cerebras",
    rewriteModel: "qwen-3.8-27b",
  });
  const markup = app.render();
  assert(markup.includes("cerebrasApiKeyLabel"));
  assert(!markup.includes("groqApiKeyLabel"));
  assert(!markup.includes("alibabaApiKeyLabel"));
});

test("local Whisper selection shows its download instead of a speech API key", () => {
  const app = screen({
    speechProvider: "OpenAI",
    speechModel: "whisper-large-v3-turbo",
  });
  const markup = app.render();
  assert(markup.includes(`data-local-model="${catalog.WHISPER_LOCAL_MODEL_ID}"`));
  assert(markup.includes("whisperSizeDesc"));
  assert(!markup.includes("openAiApiKeyLabel"));
  assert(!markup.includes("groqApiKeyLabel"));
  assert(!markup.includes("(local)"));
});

for (const [kind, providers, getOptions, index] of [
  ["speech", catalog.speechProviderOptions, catalog.getSpeechModelOptions, 0],
  ["rewrite", catalog.rewriteProviderOptions, catalog.getRewriteModelOptions, 1],
]) {
  for (const provider of providers) {
    for (const option of getOptions(provider)) {
      test(`${kind} selector displays ${provider} ${option.label} after selection and reload`, () => {
        const app = screen();
        app.render();
        const value = `${provider}::${option.setting}`;
        app.dropdowns[index].onChange(value);

        for (const current of [app, screen(app.models)]) {
          const markup = current.render();
          const dropdown = current.dropdowns[index];
          assert.equal(dropdown.value, value);
          const selected = dropdown.options.find((entry) => entry.value === dropdown.value);
          assert.equal(selected.label, `${provider} \u2014 ${option.label}`);
          assert(markup.includes(`${provider} \u2014 ${option.label}`));
          assert(homeMarkup(current.models).includes(`${kind}Label<span class="v">${option.label}</span>`));
        }
      });
    }
  }
}
