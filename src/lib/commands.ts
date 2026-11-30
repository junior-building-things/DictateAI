import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import type { HistoryEntry, ModelInfo, VocabularyTerm } from "./types";

// Settings
export const getSettings = () =>
  invoke<[string, string][]>("get_settings");

export const getSetting = (key: string) =>
  invoke<string>("get_setting", { key });

export const saveSetting = (key: string, value: string) =>
  invoke<void>("save_setting", { key, value });

export const updateHotkey = (hotkey: string) =>
  invoke<void>("update_hotkey", { hotkey });

export const getDefaultSystemPrompt = () =>
  invoke<string>("get_default_system_prompt");

export const checkAccessibility = () =>
  invoke<boolean>("check_accessibility");

export const checkMicrophonePermission = () =>
  invoke<string>("check_microphone_permission");

export const promptMicrophonePermission = () =>
  invoke<void>("prompt_microphone_permission");

export const promptAccessibilityPermission = () =>
  invoke<void>("prompt_accessibility_permission");

// History
export const getHistory = (page: number, perPage: number) =>
  invoke<[HistoryEntry[], number]>("get_history", { page, perPage });

export const deleteHistoryEntry = (id: number) =>
  invoke<void>("delete_history_entry", { id });

export const updateHistoryEntry = (id: number, rewritten: string) =>
  invoke<void>("update_history_entry", { id, rewritten });

export const setHistoryFavorite = (id: number, favorited: boolean) =>
  invoke<void>("set_history_favorite", { id, favorited });

export const clearHistory = () =>
  invoke<void>("clear_history");

// Vocabulary
export const getVocabulary = () =>
  invoke<VocabularyTerm[]>("get_vocabulary");

export const filterUnknownVocabularyTerms = (terms: string[]) =>
  invoke<string[]>("filter_unknown_vocabulary_terms", { terms });

export const addVocabularyTerm = (
  term: string,
  phonetic: string | null,
  definition: string | null,
  category: string
) =>
  invoke<number>("add_vocabulary_term", { term, phonetic, definition, category });

/** Ask the configured rewrite model for a simple ASCII phonetic of a term.
 * Rejects if the user's rewrite provider isn't reachable (no API key, etc.) —
 * callers should fall back to a null phonetic on error. */
export const generatePhonetic = (term: string) =>
  invoke<string>("generate_phonetic", { term });

export const updateVocabularyTerm = (
  id: number,
  term: string,
  phonetic: string | null,
  definition: string | null,
  category: string
) =>
  invoke<void>("update_vocabulary_term", { id, term, phonetic, definition, category });

export const deleteVocabularyTerm = (id: number) =>
  invoke<void>("delete_vocabulary_term", { id });

// Models
export const getAvailableModels = () =>
  invoke<ModelInfo[]>("get_available_models");

export const validateGeminiApiKey = (apiKey: string, modelName: string) =>
  invoke<boolean>("validate_gemini_api_key", { apiKey, modelName });

export const validateOpenAiApiKey = (apiKey: string) =>
  invoke<boolean>("validate_openai_api_key", { apiKey });

export const validateDeepgramApiKey = (apiKey: string) =>
  invoke<boolean>("validate_deepgram_api_key", { apiKey });

export const validateGoogleSpeechConfig = (
  apiKey: string,
  projectId: string,
  region: string
) =>
  invoke<boolean>("validate_google_speech_config", { apiKey, projectId, region });

export const validateNvidiaConfig = (baseUrl: string, apiKey: string) =>
  invoke<boolean>("validate_nvidia_config", { baseUrl, apiKey });

export const validateAlibabaApiKey = (apiKey: string) =>
  invoke<boolean>("validate_alibaba_api_key", { apiKey });

export const validateGroqApiKey = (apiKey: string) =>
  invoke<boolean>("validate_groq_api_key", { apiKey });

export const validateCerebrasApiKey = (apiKey: string) =>
  invoke<boolean>("validate_cerebras_api_key", { apiKey });

// Local models (on-device STT + LLM)
export interface LocalModelStatus {
  id: string;
  installed: boolean;
  path: string | null;
}

export const localModelStatus = (modelId: string) =>
  invoke<LocalModelStatus>("local_model_status", { modelId });

export const downloadLocalModel = (modelId: string) =>
  invoke<string>("download_local_model", { modelId });

export const deleteLocalModel = (modelId: string) =>
  invoke<void>("delete_local_model", { modelId });

export type AppleFmAvailability =
  | "available"
  | "unavailable"
  | "not-built"
  | "unsupported";

export const appleFmAvailability = () =>
  invoke<AppleFmAvailability>("apple_fm_availability");

// App State
export const getAppState = () =>
  invoke<string>("get_app_state");

export interface ProcessingModeStatus {
  speechReady: boolean;
  rewriteReady: boolean;
}

/** Whether the currently-selected speech + rewrite providers have their
 * credentials / local models in place. Drives the Dashboard's "Configure
 * speech/rewrite model" hero copy. */
export const getProcessingModeStatus = () =>
  invoke<ProcessingModeStatus>("processing_mode_status");

export const cancelProcessing = () =>
  invoke<void>("cancel_processing");

export const startManualRecording = () =>
  invoke<void>("start_manual_recording");

export const stopManualRecording = () =>
  invoke<void>("stop_manual_recording");

/** Runs `handler` when iCloud brings in settings or vocabulary from another
 * Mac. Returns the unsubscribe function, for use as an effect cleanup. */
export function onICloudSynced(handler: () => void): () => void {
  const unlisten = listen("icloud-synced", handler);
  return () => void unlisten.then((stop) => stop());
}
