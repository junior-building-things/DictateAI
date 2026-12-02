export interface LatencyBreakdown {
  audio_preparation_ms: number;
  /** Includes upload, network travel, and transcription for cloud speech models. */
  speech_request_ms: number;
  rewrite_preparation_ms: number;
  rewrite_request_ms: number;
  history_saving_ms: number;
  text_delivery_ms: number;
  other_ms: number;
}

export interface HistoryEntry {
  id: number;
  raw_text: string;
  rewritten: string;
  model_used: string;
  duration_ms: number;
  created_at: string;
  favorited: boolean;
  /** Combined rewrite-model prompt + completion tokens. 0 for local / Apple FM. */
  tokens: number;
  /** Total dictation cost in USD (speech per-minute + rewrite per-token). */
  cost: number;
  /** Ms from ending the recording to the text being delivered; null before it was recorded. */
  latency_ms: number | null;
  /** Missing or null for dictations recorded before per-stage timing was added. */
  latency_breakdown?: LatencyBreakdown | null;
}

export interface VocabularyTerm {
  id: number;
  term: string;
  phonetic: string | null;
  definition: string | null;
  category: string;
  use_count: number;
  created_at: string;
}

export interface ModelInfo {
  name: string;
  label: string;
  description: string;
  filename: string;
  size_mb: number;
}

export type AppStatus = "idle" | "recording" | "processing";
