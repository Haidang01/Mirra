pub mod checks;
pub mod fix;
pub mod model;
pub mod registry;

pub use checks::{run_diagnostics, run_diagnostics_with_registry};
pub use fix::{apply_fix, FixExecutionResult};
pub use model::{
    export_safe_telemetry_json, redact_sensitive, CheckLayer, CheckStatus, DiagnosticCheck,
    DiagnosticReport, FixAction, REPORT_SCHEMA_V2,
};
pub use registry::{
    probe_gpu_renderer_capability, CapabilityRegistry, GpuProbeSummary, MediaCapabilityProvider,
    WmfMediaCapabilityProvider,
};
