//! Phase 3B network state machine, EWMA throughput estimator, and adaptive streaming policy.
//!
//! Ownership: Worker 2 (`crates/ffi-bridge/src/network_policy.rs`).

use crate::{AppError, OpenMusicApp};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const SETTING_STREAMING_POLICY: &str = "network.streaming_policy";

const EWMA_ALPHA: f64 = 0.3;
const WEAK_NETWORK_THRESHOLD_KBPS: f64 = 256.0;
const AUTO_LOW_THRESHOLD_KBPS: f64 = 140.0;
const AUTO_WIFI_HIGH_THRESHOLD_KBPS: f64 = 320.0;
const AUTO_WIFI_LOSSLESS_THRESHOLD_KBPS: f64 = 2000.0;
const AUTO_CELLULAR_HIGH_THRESHOLD_KBPS: f64 = 512.0;
const MIB_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NetworkState {
    #[default]
    Wifi,
    Cellular,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityTier {
    #[default]
    Auto,
    Lossless,
    High,
    Standard,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamingQualityPolicy {
    pub wifi_quality: QualityTier,
    pub cellular_quality: QualityTier,
    pub wifi_only_prefetch: bool,
    pub wifi_only_metadata_scan: bool,
    pub cellular_hires_warning_mb: u32,
    pub prefer_offline_cache: bool,
}

impl Default for StreamingQualityPolicy {
    fn default() -> Self {
        Self {
            wifi_quality: QualityTier::Lossless,
            cellular_quality: QualityTier::Standard,
            wifi_only_prefetch: true,
            wifi_only_metadata_scan: true,
            cellular_hires_warning_mb: 50,
            prefer_offline_cache: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPolicySnapshot {
    pub network_state: NetworkState,
    pub ewma_throughput_kbps: u64,
    pub effective_quality: QualityTier,
    pub recommended_prefetch_chunks: u32,
    pub policy: StreamingQualityPolicy,
}

#[derive(Debug)]
struct PolicyInner {
    network_state: NetworkState,
    policy: StreamingQualityPolicy,
    ewma_throughput_kbps: f64,
}

pub struct NetworkPolicyManager {
    inner: RwLock<PolicyInner>,
}

impl Default for NetworkPolicyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkPolicyManager {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(PolicyInner {
                network_state: NetworkState::Wifi,
                policy: StreamingQualityPolicy::default(),
                ewma_throughput_kbps: 0.0,
            }),
        }
    }

    pub fn set_network_state(&self, state: NetworkState) -> NetworkPolicySnapshot {
        let mut g = self.inner.write();
        g.network_state = state;
        self.snapshot_locked(&g)
    }

    pub fn network_state(&self) -> NetworkState {
        self.inner.read().network_state
    }

    pub fn set_policy(&self, policy: StreamingQualityPolicy) -> NetworkPolicySnapshot {
        let mut g = self.inner.write();
        g.policy = policy;
        self.snapshot_locked(&g)
    }

    pub fn policy(&self) -> StreamingQualityPolicy {
        self.inner.read().policy.clone()
    }

    pub fn record_throughput(&self, bytes: u64, duration: Duration) {
        if bytes == 0 || duration.is_zero() {
            return;
        }
        let secs = duration.as_secs_f64();
        if !secs.is_finite() || secs <= 0.0 {
            return;
        }
        let kbps = (bytes as f64 * 8.0) / (secs * 1000.0);
        if !kbps.is_finite() || kbps <= 0.0 {
            return;
        }
        let mut g = self.inner.write();
        if g.ewma_throughput_kbps <= 0.0 {
            g.ewma_throughput_kbps = kbps;
        } else {
            g.ewma_throughput_kbps =
                EWMA_ALPHA * kbps + (1.0 - EWMA_ALPHA) * g.ewma_throughput_kbps;
        }
    }

    pub fn reset_throughput(&self) {
        self.inner.write().ewma_throughput_kbps = 0.0;
    }

    pub fn ewma_throughput_kbps(&self) -> u64 {
        self.inner.read().ewma_throughput_kbps.round().max(0.0) as u64
    }

    pub fn effective_quality(&self) -> QualityTier {
        let g = self.inner.read();
        resolve_effective_quality(&g)
    }

    pub fn recommended_prefetch_chunks(&self) -> u32 {
        let g = self.inner.read();
        let quality = resolve_effective_quality(&g);
        resolve_prefetch_chunks(&g, quality)
    }

    /// Returns `true` when on `Cellular`, `cellular_hires_warning_mb > 0`, and
    /// `file_size_bytes` strictly exceeds `cellular_hires_warning_mb` MiB.
    pub fn should_warn_cellular_hires(&self, file_size_bytes: u64) -> bool {
        let g = self.inner.read();
        if g.network_state != NetworkState::Cellular || g.policy.cellular_hires_warning_mb == 0 {
            return false;
        }
        let threshold = (g.policy.cellular_hires_warning_mb as u64).saturating_mul(MIB_BYTES);
        file_size_bytes > threshold
    }

    /// Returns `true` when remote metadata scanning is permitted under the current
    /// network state and `wifi_only_metadata_scan` setting.
    pub fn allows_remote_metadata_scan(&self) -> bool {
        let g = self.inner.read();
        match g.network_state {
            NetworkState::Offline => false,
            NetworkState::Cellular => !g.policy.wifi_only_metadata_scan,
            NetworkState::Wifi => true,
        }
    }

    /// Returns `true` when playback should prefer a locally cached complete file over
    /// streaming from the remote source.
    pub fn should_prefer_offline_cache(&self) -> bool {
        let g = self.inner.read();
        g.policy.prefer_offline_cache || g.network_state == NetworkState::Offline
    }

    pub fn snapshot(&self) -> NetworkPolicySnapshot {
        let g = self.inner.read();
        self.snapshot_locked(&g)
    }

    fn snapshot_locked(&self, g: &PolicyInner) -> NetworkPolicySnapshot {
        let effective_quality = resolve_effective_quality(g);
        let recommended_prefetch_chunks = resolve_prefetch_chunks(g, effective_quality);
        NetworkPolicySnapshot {
            network_state: g.network_state,
            ewma_throughput_kbps: g.ewma_throughput_kbps.round().max(0.0) as u64,
            effective_quality,
            recommended_prefetch_chunks,
            policy: g.policy.clone(),
        }
    }
}

fn resolve_effective_quality(g: &PolicyInner) -> QualityTier {
    match g.network_state {
        NetworkState::Offline => QualityTier::Low,
        NetworkState::Wifi => match g.policy.wifi_quality {
            QualityTier::Auto => {
                if g.ewma_throughput_kbps <= 0.0 {
                    QualityTier::High
                } else if g.ewma_throughput_kbps >= AUTO_WIFI_LOSSLESS_THRESHOLD_KBPS {
                    QualityTier::Lossless
                } else if g.ewma_throughput_kbps >= AUTO_WIFI_HIGH_THRESHOLD_KBPS {
                    QualityTier::High
                } else if g.ewma_throughput_kbps >= AUTO_LOW_THRESHOLD_KBPS {
                    QualityTier::Standard
                } else {
                    QualityTier::Low
                }
            }
            explicit => explicit,
        },
        NetworkState::Cellular => match g.policy.cellular_quality {
            QualityTier::Auto => {
                if g.ewma_throughput_kbps <= 0.0 {
                    QualityTier::Standard
                } else if g.ewma_throughput_kbps >= AUTO_CELLULAR_HIGH_THRESHOLD_KBPS {
                    QualityTier::High
                } else if g.ewma_throughput_kbps >= AUTO_LOW_THRESHOLD_KBPS {
                    QualityTier::Standard
                } else {
                    QualityTier::Low
                }
            }
            explicit => explicit,
        },
    }
}

fn resolve_prefetch_chunks(g: &PolicyInner, effective_quality: QualityTier) -> u32 {
    let is_weak = (g.ewma_throughput_kbps > 0.0
        && g.ewma_throughput_kbps < WEAK_NETWORK_THRESHOLD_KBPS)
        || effective_quality == QualityTier::Low;
    match g.network_state {
        NetworkState::Offline => 0,
        NetworkState::Cellular => {
            if g.policy.wifi_only_prefetch || is_weak {
                1
            } else {
                2
            }
        }
        NetworkState::Wifi => {
            if is_weak {
                1
            } else {
                3
            }
        }
    }
}

impl OpenMusicApp {
    pub fn update_network_state(
        &self,
        state: NetworkState,
    ) -> Result<NetworkPolicySnapshot, AppError> {
        let prev = self.inner.network_policy.network_state();
        let snap = self.inner.network_policy.set_network_state(state);
        match state {
            NetworkState::Offline => self.inner.network_gate.set_offline(true),
            NetworkState::Wifi | NetworkState::Cellular => {
                if prev == NetworkState::Offline {
                    self.inner.network_gate.notify_network_restored();
                } else {
                    self.inner.network_gate.set_offline(false);
                }
            }
        }
        Ok(snap)
    }

    pub fn set_streaming_quality_policy(
        &self,
        policy: StreamingQualityPolicy,
    ) -> Result<NetworkPolicySnapshot, AppError> {
        let json =
            serde_json::to_string(&policy).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_STREAMING_POLICY, &json)?;
        Ok(self.inner.network_policy.set_policy(policy))
    }

    pub fn get_network_policy_snapshot(&self) -> Result<NetworkPolicySnapshot, AppError> {
        Ok(self.inner.network_policy.snapshot())
    }

    pub fn record_range_throughput(&self, bytes: u64, duration: Duration) {
        self.inner.network_policy.record_throughput(bytes, duration);
    }

    pub fn should_warn_cellular_hires(&self, file_size_bytes: u64) -> bool {
        self.inner
            .network_policy
            .should_warn_cellular_hires(file_size_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_network_state_machine_prefetch_and_auto_quality() {
        let mgr = NetworkPolicyManager::new();

        // Default Wifi + Lossless => prefetch 3
        let snap = mgr.snapshot();
        assert_eq!(snap.network_state, NetworkState::Wifi);
        assert_eq!(snap.effective_quality, QualityTier::Lossless);
        assert_eq!(snap.recommended_prefetch_chunks, 3);
        assert!(mgr.allows_remote_metadata_scan());

        // Cellular with default policy => Standard, prefetch 1, metadata scan blocked
        let snap = mgr.set_network_state(NetworkState::Cellular);
        assert_eq!(snap.effective_quality, QualityTier::Standard);
        assert_eq!(snap.recommended_prefetch_chunks, 1);
        assert!(!mgr.allows_remote_metadata_scan());

        // Offline => Low, prefetch 0, metadata scan blocked
        let snap = mgr.set_network_state(NetworkState::Offline);
        assert_eq!(snap.effective_quality, QualityTier::Low);
        assert_eq!(snap.recommended_prefetch_chunks, 0);
        assert!(!mgr.allows_remote_metadata_scan());

        // Auto mode adapts with EWMA throughput
        mgr.set_policy(StreamingQualityPolicy {
            wifi_quality: QualityTier::Auto,
            cellular_quality: QualityTier::Auto,
            wifi_only_prefetch: true,
            wifi_only_metadata_scan: false,
            cellular_hires_warning_mb: 50,
            prefer_offline_cache: true,
        });

        mgr.set_network_state(NetworkState::Wifi);
        assert_eq!(mgr.effective_quality(), QualityTier::High);

        // Simulate weak throughput: 10 KB in 1s == 80 kbps -> Auto drops to Low, prefetch drops to 1
        mgr.record_throughput(10_000, Duration::from_secs(1));
        assert_eq!(mgr.ewma_throughput_kbps(), 80);
        assert_eq!(mgr.effective_quality(), QualityTier::Low);
        assert_eq!(mgr.recommended_prefetch_chunks(), 1);

        // Simulate strong throughput: several fast samples -> EWMA climbs above 2000 kbps -> Lossless, prefetch 3
        for _ in 0..10 {
            mgr.record_throughput(500_000, Duration::from_secs(1)); // 4000 kbps
        }
        assert!(mgr.ewma_throughput_kbps() >= 2000);
        assert_eq!(mgr.effective_quality(), QualityTier::Lossless);
        assert_eq!(mgr.recommended_prefetch_chunks(), 3);

        // On Cellular with Auto + high throughput -> caps at High (never auto-Lossless)
        mgr.set_network_state(NetworkState::Cellular);
        assert_eq!(mgr.effective_quality(), QualityTier::High);
        assert!(mgr.allows_remote_metadata_scan());
    }

    #[test]
    fn test_cellular_hires_warning_predicate() {
        let mgr = NetworkPolicyManager::new();
        let fifty_mb = 50 * MIB_BYTES;
        let sixty_mb = 60 * MIB_BYTES;

        // Wifi never warns
        assert!(!mgr.should_warn_cellular_hires(sixty_mb));

        // Cellular warns strictly above threshold
        mgr.set_network_state(NetworkState::Cellular);
        assert!(!mgr.should_warn_cellular_hires(fifty_mb));
        assert!(mgr.should_warn_cellular_hires(fifty_mb + 1));
        assert!(mgr.should_warn_cellular_hires(sixty_mb));

        // Threshold 0 disables warning
        mgr.set_policy(StreamingQualityPolicy {
            cellular_hires_warning_mb: 0,
            ..StreamingQualityPolicy::default()
        });
        assert!(!mgr.should_warn_cellular_hires(sixty_mb));
    }

    #[test]
    fn test_streaming_policy_persistence_and_reopen_hydration() {
        let dir = tempdir().unwrap();
        let custom_policy = StreamingQualityPolicy {
            wifi_quality: QualityTier::Auto,
            cellular_quality: QualityTier::Low,
            wifi_only_prefetch: false,
            wifi_only_metadata_scan: false,
            cellular_hires_warning_mb: 25,
            prefer_offline_cache: false,
        };

        {
            let app = OpenMusicApp::open(dir.path()).unwrap();
            let snap = app
                .set_streaming_quality_policy(custom_policy.clone())
                .unwrap();
            assert_eq!(snap.policy, custom_policy);
        }

        // Reopen app and verify streaming policy was hydrated from app_settings
        let reopened = OpenMusicApp::open(dir.path()).unwrap();
        let snap = reopened.get_network_policy_snapshot().unwrap();
        assert_eq!(snap.policy, custom_policy);
    }
}
