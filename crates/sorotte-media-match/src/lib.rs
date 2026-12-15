mod anchors;
#[cfg(not(target_arch = "wasm32"))]
mod audio_v3;
#[cfg(not(target_arch = "wasm32"))]
mod diagnostic_harness;
#[cfg(not(target_arch = "wasm32"))]
mod diagnostics;
mod exact;
#[cfg(not(target_arch = "wasm32"))]
mod extraction;
mod identity;
mod matching;
#[cfg(not(target_arch = "wasm32"))]
mod media_index;
#[cfg(not(target_arch = "wasm32"))]
mod report_compare;
mod settings;
mod timeline_v3;
mod tuning;
mod types;
#[cfg(not(target_arch = "wasm32"))]
mod v3_index;
mod wire;

// Anchor row types are public because they are part of `MediaFingerprintRecord`.
pub use anchors::AudioAnchor;
#[cfg(not(target_arch = "wasm32"))]
pub use diagnostic_harness::{
    MediaMatchV3DiagnosticCandidateReport, MediaMatchV3DiagnosticCaseReport,
    MediaMatchV3DiagnosticDecisionReport, MediaMatchV3DiagnosticExpectation,
    MediaMatchV3DiagnosticFingerprintReport, MediaMatchV3DiagnosticHardNegative,
    MediaMatchV3DiagnosticHardNegativeReport, MediaMatchV3DiagnosticIndexMode,
    MediaMatchV3DiagnosticManifest, MediaMatchV3DiagnosticManifestCase,
    MediaMatchV3DiagnosticReport, MediaMatchV3DiagnosticRetrievalCandidateReport,
    MediaMatchV3DiagnosticRetrievalReport, MediaMatchV3DiagnosticRunOptions,
    MediaMatchV3DiagnosticSummaryReport, MediaMatchV3ResolvedManifest,
    MediaMatchV3ResolvedManifestCandidate, MediaMatchV3ResolvedManifestCase,
    MediaMatchV3ResolvedManifestHardNegative, MediaMatchV3SourceIndexReport,
    media_match_v3_diagnostic_manifest_from_json, media_match_v3_diagnostic_manifest_report_json,
    resolve_media_match_v3_diagnostic_manifest, run_media_match_v3_diagnostic_manifest,
    validate_media_match_v3_diagnostic_manifest,
};
#[cfg(not(target_arch = "wasm32"))]
pub use diagnostics::{
    MediaMatchV3DiagnosticSummary, summarize_decision_v3_diagnostics,
    summarize_instrumented_record_v3_diagnostics, summarize_record_v3_diagnostics,
};
pub use exact::{ExactMatch, ExactMatches};
#[cfg(not(target_arch = "wasm32"))]
pub use extraction::{
    InstrumentedMediaFingerprint, MediaAudioStreamMetrics, MediaExtractionTimings,
    MediaFingerprintError, MediaFingerprintExtractionReport, MediaMatchToolPaths,
    MediaToolInvocationCounts, fingerprint_media_file_with_report, probe_media_duration_seconds,
    run_tool_probe,
};
pub use identity::normalize_media_path;
pub use matching::{MediaMatchCandidateDecision, decide_media_match, rank_media_match_candidates};
#[cfg(not(target_arch = "wasm32"))]
pub use media_index::{
    MediaIndexBuildTransaction, MediaIndexCommitError, MediaIndexCommitOutcome,
    MediaIndexInventoryEntry, MediaIndexRecordReader, MediaIndexService, MediaIndexSession,
    MediaIndexSummary,
};
#[cfg(not(target_arch = "wasm32"))]
pub use report_compare::{
    MediaMatchV3ReportComparison, MediaMatchV3ReportComparisonSummary,
    MediaMatchV3ReportCompatibility, MediaMatchV3ReportCompatibilityOptions,
    MediaMatchV3ReportMetricDelta, MediaMatchV3ReportPairKey, MediaMatchV3ReportStatusChange,
    MediaMatchV3ReportValueChange, compare_media_match_v3_reports,
    compare_media_match_v3_reports_with_options, validate_media_match_v3_diagnostic_report,
    validate_media_match_v3_report_pair_compatible,
};
pub use settings::{
    MEDIA_MATCH_V3_AUDIO_ALGORITHM, MEDIA_MATCH_V3_FINGERPRINT_CACHE_VERSION,
    MEDIA_MATCH_V3_PROFILE_LABEL, MediaExtractionSettings, MediaSampledAudioPolicy,
    media_extraction_settings_hash, media_match_v3_fingerprint_config_hash,
};
pub use timeline_v3::{map_candidate_position_to_query_ms, map_query_position_to_candidate_ms};
pub use tuning::{V3Tuning, current_v3_tuning};
pub use types::{
    AlignedSegmentV3, AudioMatchEvidence, MatchClassV3, MediaDurationCompatibility,
    MediaFileIdentity, MediaFingerprintRecord, MediaMatchAutoplayPolicy, MediaMatchCache,
    MediaMatchDecision, MediaMatchEvidence, MediaMatchSettings, MediaMatchTier,
    MediaTimelineAlignment, MediaTimelineMapV3, MetadataMatchEvidence, TimelinePositionMapResult,
    media_duration_compatibility_ms, media_duration_ratio_ms,
};
// These result types are part of public diagnostic and service responses. Raw SQLite/index
// operations remain private behind `MediaIndexService` and `MediaIndexSession`.
#[cfg(not(target_arch = "wasm32"))]
pub use v3_index::{
    MediaMatchV3RetrievalStats, MediaMatchV3RetrievedCandidate, MediaMatchV3SaveStats,
    MediaMatchV3SqliteObjectBytes, MediaMatchV3SqliteRowCount, MediaMatchV3SqliteSizeReport,
};
pub use wire::{
    MediaMatchWireAnchorBlock, MediaMatchWireProfile, MediaMatchWireSignature,
    decide_media_match_against_wire_signature, media_anchor_profile_from_wire_profile,
    media_match_wire_anchor_profile_from_anchor_profile, media_match_wire_signature_from_records,
    media_match_wire_signature_from_value, media_match_wire_value_from_records,
};

pub const MEDIA_MATCH_ALGORITHM_VERSION: u32 = 3;
pub const MEDIA_MATCH_FILE_PAYLOAD_KEY: &str = "mediaMatch";
pub const MEDIA_MATCH_WIRE_SCHEMA_V3: &str = "sorotte.mediaMatch.v3";
pub const MEDIA_MATCH_WIRE_MAX_BYTES: usize = 32 * 1024;
pub const MEDIA_MATCH_ANCHOR_VERSION: u32 = 3;

#[cfg(test)]
mod tests;
