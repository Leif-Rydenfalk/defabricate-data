//! `defabricate.footage` typed API contract.
//!
//! Technician footage (admin.defabricate.com/technicians: phone-headband repair
//! videos with narration) in, labeled robot-training data out. The ops mirror
//! the CLI one-to-one so agents and humans drive the same pipeline.

ce_wire::api! {
    api DefabricateFootage = "defabricate.footage", version 1;
    types {
        pub struct Health { pub ok: bool, pub version: String, pub uptime_s: u64, pub videos: u64, pub pending_jobs: u64 }
        pub struct IngestReq { pub paths: Vec<String>, pub technician: Option<String>, pub device: Option<String>, pub from_admin: bool }
        pub struct IngestResp { pub registered: Vec<String>, pub errors: Vec<String> }
        pub struct RunReq { pub stage: Option<String>, pub video: Option<String>, pub limit: u32, pub force: bool }
        pub struct RunResp { pub ran: u32, pub pending: u64 }
        pub struct StageState { pub stage: String, pub status: String }
        pub struct VideoStatus { pub video_id: String, pub technician: Option<String>, pub device: Option<String>, pub duration_s: Option<f64>, pub stages: Vec<StageState> }
        pub struct StatusResp { pub videos: u64, pub labels: u64, pub pending: u64, pub per_video: Vec<VideoStatus> }
        pub struct ExportReq { pub format: String, pub out: Option<String>, pub min_confidence: f64 }
        pub struct ExportResp { pub out: String, pub videos: u64, pub episodes: u64, pub steps: u64, pub dropped_offvocab: u64 }
        pub struct VerifyResp { pub ok: bool, pub problems: Vec<String> }
        pub struct ReviewReq { pub video: Option<String> }
        pub struct ReviewResp { pub built: Vec<String> }
        pub struct ValidateReq { pub video: Option<String>, pub llm_url: Option<String>, pub model: Option<String> }
        pub struct ValidateSummary { pub video_id: String, pub score: u32, pub would_train_on_this: bool, pub missed: u32, pub wrong: u32, pub report_path: String }
        pub struct ValidateResp { pub validated: u32, pub failed: u32, pub reports: Vec<ValidateSummary> }
        pub enum FootageError { Invalid(String), Failed(String) }
    }
    ops {
        1 => HealthOp(()) -> Health, needs "defabricate.footage:health";
        2 => IngestOp(IngestReq) -> Result<IngestResp, FootageError>, needs "defabricate.footage:ingest";
        3 => RunOp(RunReq) -> Result<RunResp, FootageError>, needs "defabricate.footage:run";
        4 => StatusOp(()) -> StatusResp, needs "defabricate.footage:status";
        5 => ExportOp(ExportReq) -> Result<ExportResp, FootageError>, needs "defabricate.footage:export";
        6 => VerifyOp(()) -> VerifyResp, needs "defabricate.footage:status";
        7 => ReviewOp(ReviewReq) -> ReviewResp, needs "defabricate.footage:review";
        8 => ValidateOp(ValidateReq) -> Result<ValidateResp, FootageError>, needs "defabricate.footage:validate";
    }
}