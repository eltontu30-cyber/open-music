import 'dart:async';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;
import 'package:path_provider/path_provider.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import '../widgets/ag_components.dart';
import '../widgets/equalizer_sheet.dart';

/// Stable widget keys exposed for integration & widget tests.
abstract final class SettingsViewKeys {
  static const Key scrollView = Key('settings_scroll_view');

  // Section cards
  static const Key audioSection = Key('settings_section_audio');
  static const Key networkSection = Key('settings_section_network');
  static const Key storageSection = Key('settings_section_storage');
  static const Key backupSection = Key('settings_section_backup');

  // Section 1: Audio & DSP
  static const Key rgModeOff = Key('settings_rg_mode_off');
  static const Key rgModeTrack = Key('settings_rg_mode_track');
  static const Key rgModeAlbum = Key('settings_rg_mode_album');
  static const Key rgPreampSlider = Key('settings_rg_preamp_slider');
  static const Key rgFallbackSlider = Key('settings_rg_fallback_slider');
  static const Key rgPreventClippingSwitch =
      Key('settings_rg_prevent_clipping_switch');
  static const Key openEqButton = Key('settings_open_eq_button');
  static const Key openSpeedButton = Key('settings_open_speed_button');
  static const Key speedPerTrackSwitch = Key('settings_speed_per_track_switch');
  static const Key hqResamplerSwitch = Key('settings_hq_resampler_switch');

  // Section 2: Network & Adaptive Bitrate
  static const Key networkStatusBadge = Key('settings_network_status_badge');
  static const Key wifiQualitySelector = Key('settings_wifi_quality_selector');
  static const Key cellularQualitySelector =
      Key('settings_cellular_quality_selector');
  static const Key wifiOnlyPrefetchSwitch =
      Key('settings_wifi_only_prefetch_switch');
  static const Key wifiOnlyMetadataScanSwitch =
      Key('settings_wifi_only_metadata_scan_switch');
  static const Key cellularHiresWarningSelector =
      Key('settings_cellular_hires_warning_selector');
  static const Key preferOfflineCacheSwitch =
      Key('settings_prefer_offline_cache_switch');

  // Section 3: Storage & Offline Cache
  static const Key cacheUsageBar = Key('settings_cache_usage_bar');
  static const Key cacheQuotaSlider = Key('settings_cache_quota_slider');
  static const Key clearUnpinnedCacheButton =
      Key('settings_clear_unpinned_cache_button');
  static const Key pinnedTracksList = Key('settings_pinned_tracks_list');
  static Key unpinTrackButton(String trackId) =>
      Key('settings_unpin_track_$trackId');

  // Section 4: Backup & Restore
  static const Key exportLocalJsonButton =
      Key('settings_export_local_json_button');
  static const Key importLocalJsonButton =
      Key('settings_import_local_json_button');
  static const Key importJsonTextField = Key('settings_import_json_textfield');
  static const Key importJsonConfirmButton =
      Key('settings_import_json_confirm_button');
  static const Key webdavSourceDropdown =
      Key('settings_webdav_source_dropdown');
  static const Key webdavPathField = Key('settings_webdav_path_field');
  static const Key webdavBackupButton = Key('settings_webdav_backup_button');
  static const Key webdavRestoreButton = Key('settings_webdav_restore_button');
  static const Key backupStatusBanner = Key('settings_backup_status_banner');
}

/// Global Settings Center (`/settings`) styled in Antigravity Obsidian Dark.
///
/// Organizes all Phase 3A & 3B controls into 4 clear sections:
/// 1. 音频与音效 (Audio & DSP)
/// 2. 网络与自适应码率 (Network & Adaptive Bitrate)
/// 3. 存储与离线缓存 (Storage & Offline Cache)
/// 4. 配置备份与恢复 (Backup & Restore: Local JSON + WebDAV)
class SettingsView extends ConsumerStatefulWidget {
  const SettingsView({
    super.key,
    this.onExportLocalFile,
    this.onImportLocalFile,
  });

  /// Optional delegate to persist exported JSON to a local file (returns path).
  final Future<String> Function(String jsonPayload)? onExportLocalFile;

  /// Optional delegate to read backup JSON from a local file.
  final Future<String?> Function()? onImportLocalFile;

  @override
  ConsumerState<SettingsView> createState() => _SettingsViewState();
}

class _SettingsViewState extends ConsumerState<SettingsView> {
  static const String _defaultBackupFileName = 'open-music-backup.json';
  static const List<int> _hiresWarningOptionsMb = [0, 20, 50, 100, 200];
  static const List<double> _quickSpeeds = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

  final TextEditingController _webdavPathCtrl = TextEditingController(
    text: '/$_defaultBackupFileName',
  );

  String? _selectedWebdavSourceId;
  bool _busyBackup = false;
  bool _busyCache = false;
  String? _backupStatusMessage;
  bool _backupStatusIsError = false;
  double? _draggingQuotaMib;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final engine = ref.read(engineClientProvider);
      unawaited(_refreshBackendSnapshots(engine));
    });
  }

  Future<void> _refreshBackendSnapshots(OpenMusicEngineClient engine) async {
    try {
      await engine.refreshCacheStats();
    } catch (_) {}
    try {
      await engine.refreshNetworkPolicy();
    } catch (_) {}
  }

  @override
  void dispose() {
    _webdavPathCtrl.dispose();
    super.dispose();
  }

  String _formatDb(double db) {
    if (db.abs() < 0.05) return '0.0 dB';
    final sign = db > 0 ? '+' : '';
    return '$sign${db.toStringAsFixed(1)} dB';
  }

  String _formatBalance(double balance) {
    if (balance.abs() < 0.02) return '居中';
    final pct = (balance.abs() * 100).round();
    return balance < 0 ? 'L $pct%' : 'R $pct%';
  }

  void _setBackupStatus(String message, {bool isError = false}) {
    if (!mounted) return;
    setState(() {
      _backupStatusMessage = message;
      _backupStatusIsError = isError;
    });
  }

  Future<String?> _tryWriteLocalBackupFile(
    OpenMusicEngineClient engine,
    String payload,
  ) async {
    if (widget.onExportLocalFile != null) {
      return widget.onExportLocalFile!(payload);
    }
    try {
      final baseDir = engine.dataDir ??
          (await getApplicationDocumentsDirectory()).path;
      final outPath = p.join(baseDir, _defaultBackupFileName);
      final file = File(outPath);
      await file.parent.create(recursive: true);
      await file.writeAsString(payload);
      return outPath;
    } catch (_) {
      return null;
    }
  }

  Future<String?> _tryReadLocalBackupFile(OpenMusicEngineClient engine) async {
    if (widget.onImportLocalFile != null) {
      return widget.onImportLocalFile!();
    }
    try {
      final baseDir = engine.dataDir ??
          (await getApplicationDocumentsDirectory()).path;
      final file = File(p.join(baseDir, _defaultBackupFileName));
      if (!await file.exists()) return null;
      return await file.readAsString();
    } catch (_) {
      return null;
    }
  }

  Future<void> _handleExportLocalJson(OpenMusicEngineClient engine) async {
    setState(() => _busyBackup = true);
    try {
      final jsonPayload = await engine.exportAppBackupJson();
      final savedPath = await _tryWriteLocalBackupFile(engine, jsonPayload);
      _setBackupStatus(
        savedPath != null
            ? '已导出本地备份：$savedPath'
            : '已生成 JSON 配置备份（可在弹窗中复制保存）',
      );
      if (!mounted) return;
      await showDialog<void>(
        context: context,
        builder: (ctx) => _ExportJsonDialog(
          jsonPayload: jsonPayload,
          savedPath: savedPath,
        ),
      );
    } catch (e) {
      _setBackupStatus('导出失败：$e', isError: true);
    } finally {
      if (mounted) {
        setState(() => _busyBackup = false);
      }
    }
  }

  Future<void> _handleImportLocalJson(OpenMusicEngineClient engine) async {
    final preloaded = await _tryReadLocalBackupFile(engine);
    if (!mounted) return;
    final payload = await showDialog<String>(
      context: context,
      builder: (ctx) => _ImportJsonDialog(initialPayload: preloaded),
    );
    if (payload == null || payload.trim().isEmpty || !mounted) return;

    setState(() => _busyBackup = true);
    try {
      final summary = await engine.importAppBackupJson(payload);
      _setBackupStatus('本地恢复成功：${summary.formattedSummary}');
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('恢复完成：${summary.formattedSummary}')),
        );
      }
    } catch (e) {
      _setBackupStatus('本地恢复失败：$e', isError: true);
    } finally {
      if (mounted) {
        setState(() => _busyBackup = false);
      }
    }
  }

  Future<void> _handleWebdavBackup(
    OpenMusicEngineClient engine,
    String sourceId,
  ) async {
    final path = _webdavPathCtrl.text.trim().isEmpty
        ? '/$_defaultBackupFileName'
        : _webdavPathCtrl.text.trim();
    setState(() => _busyBackup = true);
    try {
      final result = await engine.backupConfigToWebdav(
        sourceId: sourceId,
        remotePath: path,
      );
      _setBackupStatus('WebDAV 备份成功：$result');
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('已备份配置到 WebDAV：$result')),
        );
      }
    } catch (e) {
      _setBackupStatus('WebDAV 备份失败：$e', isError: true);
    } finally {
      if (mounted) {
        setState(() => _busyBackup = false);
      }
    }
  }

  Future<void> _handleWebdavRestore(
    OpenMusicEngineClient engine,
    String sourceId,
  ) async {
    final path = _webdavPathCtrl.text.trim().isEmpty
        ? '/$_defaultBackupFileName'
        : _webdavPathCtrl.text.trim();
    setState(() => _busyBackup = true);
    try {
      final summary = await engine.restoreConfigFromWebdav(
        sourceId: sourceId,
        remotePath: path,
      );
      _setBackupStatus('WebDAV 恢复成功：${summary.formattedSummary}');
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('已从 WebDAV 恢复：${summary.formattedSummary}')),
        );
      }
    } catch (e) {
      _setBackupStatus('WebDAV 恢复失败：$e', isError: true);
    } finally {
      if (mounted) {
        setState(() => _busyBackup = false);
      }
    }
  }

  Future<void> _handleClearUnpinnedCache(OpenMusicEngineClient engine) async {
    setState(() => _busyCache = true);
    try {
      final stats = await engine.clearUnpinnedCache();
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(
            content: Text(
              '已清理非固定缓存，保留 ${stats.pinnedTrackCount} 首离线固定曲目（${CacheStatsModel.formatBytes(stats.pinnedBytes)}）',
            ),
          ),
        );
      }
    } finally {
      if (mounted) {
        setState(() => _busyCache = false);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final engine = ref.watch(engineClientProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;

    return Scaffold(
      backgroundColor: AppColors.canvas,
      appBar: AppBar(
        flexibleSpace: const AgGlassSurface(
          borderBottom: true,
          child: SizedBox.expand(),
        ),
        title: const Text(
          '全局设置',
          style: TextStyle(
            fontSize: 17,
            fontWeight: FontWeight.w700,
            letterSpacing: -0.3,
          ),
        ),
        leading: IconButton(
          tooltip: '返回',
          icon: const Icon(Icons.arrow_back_rounded),
          onPressed: () {
            if (context.canPop()) {
              context.pop();
            } else {
              context.go('/home');
            }
          },
        ),
      ),
      body: ListenableBuilder(
        listenable: engine,
        builder: (context, _) {
          final webdavSources = engine.sources
              .where((s) => s.kind == SourceKind.webdav)
              .toList();
          final effectiveWebdavId =
              webdavSources.any((s) => s.id == _selectedWebdavSourceId)
                  ? _selectedWebdavSourceId
                  : (webdavSources.isNotEmpty ? webdavSources.first.id : null);

          return Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 820),
              child: ListView(
                key: SettingsViewKeys.scrollView,
                padding: EdgeInsets.fromLTRB(
                  isWide ? 24 : 16,
                  8,
                  isWide ? 24 : 16,
                  40,
                ),
                children: [
                  _buildAudioDspSection(context, engine),
                  const SizedBox(height: 16),
                  _buildNetworkSection(context, engine),
                  const SizedBox(height: 16),
                  _buildStorageSection(context, engine),
                  const SizedBox(height: 16),
                  _buildBackupSection(
                    context,
                    engine,
                    webdavSources: webdavSources,
                    selectedWebdavId: effectiveWebdavId,
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }

  // ==========================================================================
  // Section 1: 音频与音效 (Audio & DSP)
  // ==========================================================================

  Widget _buildAudioDspSection(
    BuildContext context,
    OpenMusicEngineClient engine,
  ) {
    final dsp = engine.playback.dsp;
    final rg = dsp.replayGain;
    final eq = dsp.equalizer;
    final speed = engine.playback.playbackSpeed.clamp(0.5, 2.0);
    final eqSubtitle = eq.enabled
        ? '已开启 · ${dsp.activePresetName ?? "自定义"} · 声道平衡 ${_formatBalance(eq.balance)}'
        : '已旁路 · 10 段 Biquad EQ 与左右声道平衡';

    return _SettingsSectionCard(
      key: SettingsViewKeys.audioSection,
      icon: Icons.graphic_eq_rounded,
      title: '音频与音效',
      subtitle: 'Scheme A 纯 Rust 解码管线 DSP（零实时回调阻塞）',
      children: [
        // ReplayGain Mode
        const _SubLabel('音量均衡 (ReplayGain)'),
        const SizedBox(height: 8),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: ReplayGainMode.values.map((mode) {
            final selected = rg.mode == mode;
            final key = switch (mode) {
              ReplayGainMode.off => SettingsViewKeys.rgModeOff,
              ReplayGainMode.track => SettingsViewKeys.rgModeTrack,
              ReplayGainMode.album => SettingsViewKeys.rgModeAlbum,
            };
            return ChoiceChip(
              key: key,
              label: Text(
                mode.label,
                style: TextStyle(
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textPrimary,
                ),
              ),
              selected: selected,
              onSelected: (_) => unawaited(
                engine.setReplayGainConfig(rg.copyWith(mode: mode)),
              ),
            );
          }).toList(),
        ),
        const SizedBox(height: 10),

        // ReplayGain Preamp & Fallback
        _LabeledSliderRow(
          label: '前置增益',
          valueLabel: _formatDb(rg.preampDb),
          sliderKey: SettingsViewKeys.rgPreampSlider,
          min: -12.0,
          max: 12.0,
          divisions: 48,
          value: rg.preampDb.clamp(-12.0, 12.0),
          onChanged: (v) => unawaited(
            engine.setReplayGainConfig(rg.copyWith(preampDb: v)),
          ),
        ),
        _LabeledSliderRow(
          label: '无标签兜底',
          valueLabel: _formatDb(rg.fallbackPreampDb),
          sliderKey: SettingsViewKeys.rgFallbackSlider,
          min: -12.0,
          max: 6.0,
          divisions: 36,
          value: rg.fallbackPreampDb.clamp(-12.0, 6.0),
          onChanged: (v) => unawaited(
            engine.setReplayGainConfig(rg.copyWith(fallbackPreampDb: v)),
          ),
        ),
        _SettingsSwitchTile(
          switchKey: SettingsViewKeys.rgPreventClippingSwitch,
          title: '防削波保护 (Prevent Clipping)',
          subtitle: '存在峰值标签时自动限制增益上限，避免数字破音',
          value: rg.preventClipping,
          onChanged: (v) => unawaited(
            engine.setReplayGainConfig(rg.copyWith(preventClipping: v)),
          ),
        ),
        const Divider(height: 20),

        // 10-band EQ & L/R balance entry
        InkWell(
          key: SettingsViewKeys.openEqButton,
          onTap: () => showEqualizerSheet(context, engine),
          borderRadius: BorderRadius.circular(AppRadii.md),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 12),
            decoration: BoxDecoration(
              color: AppColors.surfaceElevated,
              borderRadius: BorderRadius.circular(AppRadii.md),
              border: Border.all(color: AppColors.borderSubtle),
            ),
            child: Row(
              children: [
                Container(
                  width: 36,
                  height: 36,
                  decoration: BoxDecoration(
                    color: eq.enabled
                        ? AppColors.accentSoft
                        : AppColors.surfaceHover,
                    borderRadius: BorderRadius.circular(AppRadii.sm),
                  ),
                  child: Icon(
                    Icons.tune_rounded,
                    size: 18,
                    color: eq.enabled
                        ? AppColors.accent
                        : AppColors.textSecondary,
                  ),
                ),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const Text(
                        '10 段均衡器与声道平衡',
                        style: TextStyle(
                          fontSize: 14,
                          fontWeight: FontWeight.w600,
                          color: AppColors.textPrimary,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        eqSubtitle,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 12,
                          color: AppColors.textSecondary,
                        ),
                      ),
                    ],
                  ),
                ),
                const Icon(
                  Icons.chevron_right_rounded,
                  color: AppColors.textTertiary,
                ),
              ],
            ),
          ),
        ),
        const Divider(height: 20),

        // Playback Speed Default & Per-Track Scope
        Row(
          children: [
            const Expanded(
              child: _SubLabel('默认倍速 (WSOLA 变速不变调)'),
            ),
            TextButton.icon(
              key: SettingsViewKeys.openSpeedButton,
              onPressed: () => showPlaybackSpeedSheet(context, engine),
              icon: const Icon(Icons.speed_rounded, size: 16),
              label: Text(
                '${speed.toStringAsFixed(2)}x 微调',
                style: const TextStyle(
                  fontFeatures: AppTheme.tabularFigures,
                  color: AppColors.accent,
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 6),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: _quickSpeeds.map((s) {
            final selected = (speed - s).abs() < 0.01;
            final label = s == s.roundToDouble()
                ? '${s.toStringAsFixed(1)}x'
                : '${s}x';
            return ChoiceChip(
              label: Text(
                label,
                style: TextStyle(
                  fontFeatures: AppTheme.tabularFigures,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textPrimary,
                ),
              ),
              selected: selected,
              onSelected: (_) => unawaited(engine.setPlaybackSpeed(s)),
            );
          }).toList(),
        ),
        const SizedBox(height: 8),
        _SettingsSwitchTile(
          switchKey: SettingsViewKeys.speedPerTrackSwitch,
          title: '倍速仅本曲生效',
          subtitle: '开启后切换下一首时自动重置为 1.0x 原速旁路',
          value: dsp.speedPerTrack,
          onChanged: (v) => unawaited(engine.setPlaybackSpeedScope(v)),
        ),
        const Divider(height: 16),

        // High-quality Sinc Resampler
        _SettingsSwitchTile(
          switchKey: SettingsViewKeys.hqResamplerSwitch,
          title: '高质量 Sinc 重采样 (Rubato)',
          subtitle: '高解析度音频对齐硬件采样率时启用无混叠 Sinc 滤波（原生匹配自动旁路）',
          value: dsp.highQualityResampler,
          onChanged: (v) => unawaited(engine.setHighQualityResampler(v)),
        ),
      ],
    );
  }

  // ==========================================================================
  // Section 2: 网络与自适应码率 (Network & Adaptive Bitrate)
  // ==========================================================================

  Widget _buildNetworkSection(
    BuildContext context,
    OpenMusicEngineClient engine,
  ) {
    final snapshot = engine.networkPolicy;
    final policy = snapshot.policy;

    final Color statusColor = switch (snapshot.networkState) {
      AppNetworkState.wifi => const Color(0xFF4ADE80),
      AppNetworkState.cellular => AppColors.hiResGold,
      AppNetworkState.offline => AppColors.danger,
    };
    final IconData statusIcon = switch (snapshot.networkState) {
      AppNetworkState.wifi => Icons.wifi_rounded,
      AppNetworkState.cellular => Icons.signal_cellular_alt_rounded,
      AppNetworkState.offline => Icons.wifi_off_rounded,
    };
    final throughputText = snapshot.ewmaThroughputKbps > 0
        ? '${snapshot.ewmaThroughputKbps} kbps'
        : '-- kbps';

    return _SettingsSectionCard(
      key: SettingsViewKeys.networkSection,
      icon: Icons.network_check_rounded,
      title: '网络与自适应码率',
      subtitle: '按网络环境与实时吞吐率 (EWMA) 自动选档与流量治理',
      children: [
        // Live Network Status Badge
        Container(
          key: SettingsViewKeys.networkStatusBadge,
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
          decoration: BoxDecoration(
            color: AppColors.surfaceElevated,
            borderRadius: BorderRadius.circular(AppRadii.md),
            border: Border.all(color: AppColors.borderSubtle),
          ),
          child: Row(
            children: [
              Container(
                width: 34,
                height: 34,
                decoration: BoxDecoration(
                  color: statusColor.withValues(alpha: 0.14),
                  borderRadius: BorderRadius.circular(AppRadii.sm),
                ),
                child: Icon(statusIcon, size: 18, color: statusColor),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 8,
                      runSpacing: 4,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Container(
                              width: 7,
                              height: 7,
                              decoration: BoxDecoration(
                                color: statusColor,
                                shape: BoxShape.circle,
                              ),
                            ),
                            const SizedBox(width: 6),
                            Text(
                              '当前网络：${snapshot.networkState.label}',
                              style: const TextStyle(
                                fontSize: 13.5,
                                fontWeight: FontWeight.w600,
                                color: AppColors.textPrimary,
                              ),
                            ),
                          ],
                        ),
                        Text(
                          'EWMA $throughputText',
                          style: const TextStyle(
                            fontSize: 12,
                            color: AppColors.accent,
                            fontFeatures: AppTheme.tabularFigures,
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '当前生效档位：${snapshot.effectiveQuality.label} · 建议预取 ${snapshot.recommendedPrefetchChunks} 块',
                      style: const TextStyle(
                        fontSize: 11.5,
                        color: AppColors.textSecondary,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),

        // Wi-Fi Quality Tier
        const _SubLabel('Wi-Fi 音质档位'),
        const SizedBox(height: 6),
        Wrap(
          key: SettingsViewKeys.wifiQualitySelector,
          spacing: 8,
          runSpacing: 8,
          children: QualityTier.values.map((tier) {
            final selected = policy.wifiQuality == tier;
            return ChoiceChip(
              label: Text(
                tier.label,
                style: TextStyle(
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textPrimary,
                ),
              ),
              selected: selected,
              onSelected: (_) => unawaited(
                engine.setStreamingQualityPolicy(
                  policy.copyWith(wifiQuality: tier),
                ),
              ),
            );
          }).toList(),
        ),
        const SizedBox(height: 14),

        // Cellular Quality Tier
        const _SubLabel('蜂窝网络音质档位'),
        const SizedBox(height: 6),
        Wrap(
          key: SettingsViewKeys.cellularQualitySelector,
          spacing: 8,
          runSpacing: 8,
          children: QualityTier.values.map((tier) {
            final selected = policy.cellularQuality == tier;
            return ChoiceChip(
              label: Text(
                tier.label,
                style: TextStyle(
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textPrimary,
                ),
              ),
              selected: selected,
              onSelected: (_) => unawaited(
                engine.setStreamingQualityPolicy(
                  policy.copyWith(cellularQuality: tier),
                ),
              ),
            );
          }).toList(),
        ),
        const SizedBox(height: 12),
        const Divider(height: 16),

        // Switches
        _SettingsSwitchTile(
          switchKey: SettingsViewKeys.wifiOnlyPrefetchSwitch,
          title: '仅 Wi-Fi 预取下一首',
          subtitle: '蜂窝网络下暂停后台预读，避免额外移动流量消耗',
          value: policy.wifiOnlyPrefetch,
          onChanged: (v) => unawaited(
            engine.setStreamingQualityPolicy(
              policy.copyWith(wifiOnlyPrefetch: v),
            ),
          ),
        ),
        _SettingsSwitchTile(
          switchKey: SettingsViewKeys.wifiOnlyMetadataScanSwitch,
          title: '仅 Wi-Fi 扫描远程元数据',
          subtitle: '蜂窝网络下跳过 WebDAV / 云盘目录与标签稀疏扫描',
          value: policy.wifiOnlyMetadataScan,
          onChanged: (v) => unawaited(
            engine.setStreamingQualityPolicy(
              policy.copyWith(wifiOnlyMetadataScan: v),
            ),
          ),
        ),
        _SettingsSwitchTile(
          switchKey: SettingsViewKeys.preferOfflineCacheSwitch,
          title: '优先播放本地离线缓存',
          subtitle: '命中完整本地缓存或离线固定曲目时直接零流量播放',
          value: policy.preferOfflineCache,
          onChanged: (v) => unawaited(
            engine.setStreamingQualityPolicy(
              policy.copyWith(preferOfflineCache: v),
            ),
          ),
        ),
        const Divider(height: 16),

        // Cellular Hi-Res warning threshold
        const _SubLabel('蜂窝网络大体积 Hi-Res 提醒阈值'),
        const SizedBox(height: 6),
        Wrap(
          key: SettingsViewKeys.cellularHiresWarningSelector,
          spacing: 8,
          runSpacing: 8,
          children: _hiresWarningOptionsMb.map((mb) {
            final selected = policy.cellularHiresWarningMb == mb;
            return ChoiceChip(
              label: Text(
                mb == 0 ? '关闭提醒' : '> $mb MB',
                style: TextStyle(
                  fontFeatures: AppTheme.tabularFigures,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                  color: selected
                      ? AppColors.pillPrimaryFg
                      : AppColors.textPrimary,
                ),
              ),
              selected: selected,
              onSelected: (_) => unawaited(
                engine.setStreamingQualityPolicy(
                  policy.copyWith(cellularHiresWarningMb: mb),
                ),
              ),
            );
          }).toList(),
        ),
      ],
    );
  }

  // ==========================================================================
  // Section 3: 存储与离线缓存 (Storage & Offline Cache)
  // ==========================================================================

  Widget _buildStorageSection(
    BuildContext context,
    OpenMusicEngineClient engine,
  ) {
    final stats = engine.cacheStats;
    final pinnedIds = engine.pinnedTrackIds;
    final trackById = {for (final t in engine.tracks) t.id: t};

    const minMib = 512.0; // 512 MiB
    const maxMib = 20480.0; // 20 GiB
    final currentQuotaMib = (_draggingQuotaMib ??
            (stats.quotaBytes / (1024 * 1024)))
        .clamp(minMib, maxMib);
    final displayQuotaBytes = (currentQuotaMib * 1024 * 1024).round();

    return _SettingsSectionCard(
      key: SettingsViewKeys.storageSection,
      icon: Icons.storage_rounded,
      title: '存储与离线缓存',
      subtitle: '非固定缓存受配额 LRU 自动淘汰，已离线固定曲目永久保留',
      children: [
        // Stacked Space Usage Bar
        Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Text(
                  '缓存空间占用',
                  style: TextStyle(
                    fontSize: 13,
                    fontWeight: FontWeight.w600,
                    color: AppColors.textPrimary,
                  ),
                ),
                const Spacer(),
                Text(
                  '${CacheStatsModel.formatBytes(stats.totalBytes)} / ${CacheStatsModel.formatBytes(stats.quotaBytes)}',
                  style: const TextStyle(
                    fontSize: 12,
                    color: AppColors.textSecondary,
                    fontFeatures: AppTheme.tabularFigures,
                  ),
                ),
              ],
            ),
            const SizedBox(height: 8),
            ClipRRect(
              key: SettingsViewKeys.cacheUsageBar,
              borderRadius: BorderRadius.circular(AppRadii.pill),
              child: Container(
                height: 12,
                color: AppColors.surfaceHover,
                child: LayoutBuilder(
                  builder: (context, constraints) {
                    final totalWidth = constraints.maxWidth;
                    final pinnedW = totalWidth * stats.pinnedFraction;
                    final unpinnedW = totalWidth * stats.unpinnedFraction;
                    return Row(
                      children: [
                        if (pinnedW > 0)
                          Container(
                            width: pinnedW,
                            color: AppColors.accent,
                          ),
                        if (unpinnedW > 0)
                          Container(
                            width: unpinnedW,
                            color: AppColors.hiResGold,
                          ),
                      ],
                    );
                  },
                ),
              ),
            ),
            const SizedBox(height: 10),
            Wrap(
              spacing: 16,
              runSpacing: 6,
              children: [
                _LegendDot(
                  color: AppColors.accent,
                  label:
                      '已离线固定：${CacheStatsModel.formatBytes(stats.pinnedBytes)} (${stats.pinnedTrackCount} 首)',
                ),
                _LegendDot(
                  color: AppColors.hiResGold,
                  label:
                      '非固定缓存：${CacheStatsModel.formatBytes(stats.unpinnedBytes)} (${stats.unpinnedTrackCount} 首)',
                ),
              ],
            ),
          ],
        ),
        const SizedBox(height: 14),

        // Quota Slider (512 MiB - 20 GiB)
        _LabeledSliderRow(
          label: '非固定缓存上限',
          valueLabel: CacheStatsModel.formatBytes(displayQuotaBytes),
          sliderKey: SettingsViewKeys.cacheQuotaSlider,
          min: minMib,
          max: maxMib,
          divisions: 39, // 512 MiB steps: 512 + 39 * 512 = 20480 MiB (20 GiB)
          value: currentQuotaMib,
          onChanged: (v) {
            setState(() => _draggingQuotaMib = v);
          },
          onChangeEnd: (v) {
            setState(() => _draggingQuotaMib = null);
            final bytes = (v.round()) * 1024 * 1024;
            unawaited(engine.setCacheQuotaBytes(bytes));
          },
        ),
        const SizedBox(height: 8),

        // Clear Unpinned Cache Action
        Row(
          children: [
            Expanded(
              child: OutlinedButton.icon(
                key: SettingsViewKeys.clearUnpinnedCacheButton,
                onPressed: _busyCache
                    ? null
                    : () => _handleClearUnpinnedCache(engine),
                icon: const Icon(Icons.cleaning_services_rounded, size: 17),
                label: Text(_busyCache ? '正在清理...' : '清理非固定缓存'),
              ),
            ),
          ],
        ),
        const Divider(height: 22),

        // Pinned Offline Tracks List
        Row(
          children: [
            Text(
              '已离线固定曲目 (${pinnedIds.length})',
              style: const TextStyle(
                fontSize: 13,
                fontWeight: FontWeight.w600,
                color: AppColors.textPrimary,
                fontFeatures: AppTheme.tabularFigures,
              ),
            ),
            const Spacer(),
            const Text(
              '不会被 LRU 淘汰',
              style: TextStyle(
                fontSize: 11.5,
                color: AppColors.textTertiary,
              ),
            ),
          ],
        ),
        const SizedBox(height: 8),
        Container(
          key: SettingsViewKeys.pinnedTracksList,
          decoration: BoxDecoration(
            color: AppColors.surfaceElevated,
            borderRadius: BorderRadius.circular(AppRadii.md),
            border: Border.all(color: AppColors.borderSubtle),
          ),
          child: pinnedIds.isEmpty
              ? const Padding(
                  padding: EdgeInsets.all(14),
                  child: Row(
                    children: [
                      Icon(
                        Icons.offline_pin_outlined,
                        size: 18,
                        color: AppColors.textTertiary,
                      ),
                      SizedBox(width: 8),
                      Expanded(
                        child: Text(
                          '暂无已离线固定的曲目。固定后的曲目可离线零流量无损播放。',
                          style: TextStyle(
                            fontSize: 12,
                            color: AppColors.textSecondary,
                          ),
                        ),
                      ),
                    ],
                  ),
                )
              : Column(
                  children: pinnedIds.map((trackId) {
                    final track = trackById[trackId];
                    final title = track?.title ?? '曲目 $trackId';
                    final subtitle = track != null
                        ? '${track.artist ?? "未知歌手"} · ${track.compactQualityLabel}'
                        : '已离线缓存';
                    return ListTile(
                      dense: true,
                      contentPadding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 2,
                      ),
                      leading: const Icon(
                        Icons.offline_pin_rounded,
                        size: 19,
                        color: AppColors.accent,
                      ),
                      title: Text(
                        title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 13.5,
                          fontWeight: FontWeight.w500,
                          color: AppColors.textPrimary,
                        ),
                      ),
                      subtitle: Text(
                        subtitle,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          fontSize: 11.5,
                          color: AppColors.textSecondary,
                        ),
                      ),
                      trailing: TextButton(
                        key: SettingsViewKeys.unpinTrackButton(trackId),
                        onPressed: () => unawaited(engine.unpinTrack(trackId)),
                        child: const Text(
                          '取消离线',
                          style: TextStyle(
                            fontSize: 12,
                            color: AppColors.danger,
                          ),
                        ),
                      ),
                    );
                  }).toList(),
                ),
        ),
      ],
    );
  }

  // ==========================================================================
  // Section 4: 配置备份与恢复 (Backup & Restore)
  // ==========================================================================

  Widget _buildBackupSection(
    BuildContext context,
    OpenMusicEngineClient engine, {
    required List<MusicSource> webdavSources,
    required String? selectedWebdavId,
  }) {
    return _SettingsSectionCard(
      key: SettingsViewKeys.backupSection,
      icon: Icons.backup_rounded,
      title: '配置备份与恢复',
      subtitle: '导出 EQ 预设、音频/码率偏好、自定义歌单与非敏感音源结构',
      children: [
        // Security note
        Container(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 9),
          decoration: BoxDecoration(
            color: AppColors.accentSoft,
            borderRadius: BorderRadius.circular(AppRadii.md),
            border: Border.all(color: AppColors.accent.withValues(alpha: 0.32)),
          ),
          child: const Row(
            children: [
              Icon(
                Icons.shield_outlined,
                size: 17,
                color: AppColors.accent,
              ),
              SizedBox(width: 8),
              Expanded(
                child: Text(
                  '隐私保护：备份文件默认不包含明文 WebDAV 密码、S3 Secret 或 OAuth Token。',
                  style: TextStyle(
                    fontSize: 12,
                    color: AppColors.textPrimary,
                  ),
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: 14),

        // Local JSON Export / Import
        const _SubLabel('本地 JSON 文件'),
        const SizedBox(height: 8),
        Wrap(
          spacing: 10,
          runSpacing: 8,
          children: [
            FilledButton.icon(
              key: SettingsViewKeys.exportLocalJsonButton,
              onPressed: _busyBackup
                  ? null
                  : () => _handleExportLocalJson(engine),
              icon: const Icon(Icons.file_download_outlined, size: 17),
              label: const Text('导出本地 JSON'),
            ),
            OutlinedButton.icon(
              key: SettingsViewKeys.importLocalJsonButton,
              onPressed: _busyBackup
                  ? null
                  : () => _handleImportLocalJson(engine),
              icon: const Icon(Icons.file_upload_outlined, size: 17),
              label: const Text('导入本地 JSON'),
            ),
          ],
        ),
        const Divider(height: 24),

        // WebDAV One-Click Backup / Restore
        const _SubLabel('WebDAV 云端一键备份与恢复'),
        const SizedBox(height: 8),
        if (webdavSources.isEmpty)
          Container(
            padding: const EdgeInsets.all(12),
            decoration: BoxDecoration(
              color: AppColors.surfaceElevated,
              borderRadius: BorderRadius.circular(AppRadii.md),
              border: Border.all(color: AppColors.borderSubtle),
            ),
            child: const Row(
              children: [
                Icon(
                  Icons.cloud_off_rounded,
                  size: 18,
                  color: AppColors.textTertiary,
                ),
                SizedBox(width: 8),
                Expanded(
                  child: Text(
                    '尚未配置 WebDAV 音源。请先在「音源」页面添加家庭 NAS / WebDAV 后使用云端备份。',
                    style: TextStyle(
                      fontSize: 12,
                      color: AppColors.textSecondary,
                    ),
                  ),
                ),
              ],
            ),
          )
        else ...[
          DropdownButtonFormField<String>(
            key: SettingsViewKeys.webdavSourceDropdown,
            initialValue: selectedWebdavId,
            isExpanded: true,
            decoration: const InputDecoration(
              labelText: '选择 WebDAV 音源',
            ),
            items: webdavSources
                .map(
                  (s) => DropdownMenuItem<String>(
                    value: s.id,
                    child: Text(
                      '${s.name} (${s.endpoint})',
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                )
                .toList(),
            onChanged: (v) {
              setState(() => _selectedWebdavSourceId = v);
            },
          ),
          const SizedBox(height: 10),
          TextField(
            key: SettingsViewKeys.webdavPathField,
            controller: _webdavPathCtrl,
            decoration: const InputDecoration(
              labelText: '远端备份文件路径',
              hintText: '/open-music-backup.json',
            ),
          ),
          const SizedBox(height: 12),
          Wrap(
            spacing: 10,
            runSpacing: 8,
            children: [
              FilledButton.icon(
                key: SettingsViewKeys.webdavBackupButton,
                onPressed: (_busyBackup || selectedWebdavId == null)
                    ? null
                    : () => _handleWebdavBackup(engine, selectedWebdavId),
                icon: const Icon(Icons.cloud_upload_outlined, size: 17),
                label: const Text('一键备份到 WebDAV'),
              ),
              OutlinedButton.icon(
                key: SettingsViewKeys.webdavRestoreButton,
                onPressed: (_busyBackup || selectedWebdavId == null)
                    ? null
                    : () => _handleWebdavRestore(engine, selectedWebdavId),
                icon: const Icon(Icons.cloud_download_outlined, size: 17),
                label: const Text('从 WebDAV 恢复'),
              ),
            ],
          ),
        ],

        if (_backupStatusMessage != null) ...[
          const SizedBox(height: 12),
          Container(
            key: SettingsViewKeys.backupStatusBanner,
            width: double.infinity,
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            decoration: BoxDecoration(
              color: _backupStatusIsError
                  ? AppColors.danger.withValues(alpha: 0.12)
                  : AppColors.surfaceElevated,
              borderRadius: BorderRadius.circular(AppRadii.md),
              border: Border.all(
                color: _backupStatusIsError
                    ? AppColors.danger.withValues(alpha: 0.45)
                    : AppColors.borderStrong,
              ),
            ),
            child: Text(
              _backupStatusMessage!,
              style: TextStyle(
                fontSize: 12.5,
                color: _backupStatusIsError
                    ? AppColors.danger
                    : AppColors.textPrimary,
              ),
            ),
          ),
        ],
      ],
    );
  }
}

// ============================================================================
// Reusable Obsidian Settings Components & Dialogs
// ============================================================================

class _SettingsSectionCard extends StatelessWidget {
  const _SettingsSectionCard({
    super.key,
    required this.icon,
    required this.title,
    required this.subtitle,
    required this.children,
  });

  final IconData icon;
  final String title;
  final String subtitle;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(AppRadii.lg),
        border: Border.all(color: AppColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 34,
                height: 34,
                decoration: BoxDecoration(
                  color: AppColors.surfaceElevated,
                  borderRadius: BorderRadius.circular(AppRadii.sm),
                  border: Border.all(color: AppColors.borderSubtle),
                ),
                child: Icon(icon, size: 18, color: AppColors.accent),
              ),
              const SizedBox(width: 11),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      title,
                      style: const TextStyle(
                        fontSize: 16,
                        fontWeight: FontWeight.w700,
                        letterSpacing: -0.3,
                        color: AppColors.textPrimary,
                      ),
                    ),
                    const SizedBox(height: 1),
                    Text(
                      subtitle,
                      style: const TextStyle(
                        fontSize: 11.5,
                        color: AppColors.textSecondary,
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
          const SizedBox(height: 14),
          const Divider(height: 1),
          const SizedBox(height: 14),
          ...children,
        ],
      ),
    );
  }
}

class _SubLabel extends StatelessWidget {
  const _SubLabel(this.text);

  final String text;

  @override
  Widget build(BuildContext context) {
    return Text(
      text,
      style: const TextStyle(
        fontSize: 13,
        fontWeight: FontWeight.w600,
        color: AppColors.textPrimary,
      ),
    );
  }
}

class _SettingsSwitchTile extends StatelessWidget {
  const _SettingsSwitchTile({
    required this.switchKey,
    required this.title,
    required this.subtitle,
    required this.value,
    required this.onChanged,
  });

  final Key switchKey;
  final String title;
  final String subtitle;
  final bool value;
  final ValueChanged<bool> onChanged;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  title,
                  style: const TextStyle(
                    fontSize: 13.5,
                    fontWeight: FontWeight.w500,
                    color: AppColors.textPrimary,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  subtitle,
                  style: const TextStyle(
                    fontSize: 11.5,
                    color: AppColors.textSecondary,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: 10),
          Switch(
            key: switchKey,
            value: value,
            onChanged: onChanged,
          ),
        ],
      ),
    );
  }
}

class _LabeledSliderRow extends StatelessWidget {
  const _LabeledSliderRow({
    required this.label,
    required this.valueLabel,
    required this.sliderKey,
    required this.min,
    required this.max,
    required this.value,
    required this.onChanged,
    this.divisions,
    this.onChangeEnd,
  });

  final String label;
  final String valueLabel;
  final Key sliderKey;
  final double min;
  final double max;
  final int? divisions;
  final double value;
  final ValueChanged<double> onChanged;
  final ValueChanged<double>? onChangeEnd;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            Text(
              label,
              style: const TextStyle(
                fontSize: 12.5,
                color: AppColors.textSecondary,
              ),
            ),
            const Spacer(),
            Text(
              valueLabel,
              style: const TextStyle(
                fontSize: 12,
                fontWeight: FontWeight.w600,
                color: AppColors.accent,
                fontFeatures: AppTheme.tabularFigures,
              ),
            ),
          ],
        ),
        Slider(
          key: sliderKey,
          min: min,
          max: max,
          divisions: divisions,
          value: value.clamp(min, max),
          onChanged: onChanged,
          onChangeEnd: onChangeEnd,
        ),
      ],
    );
  }
}

class _LegendDot extends StatelessWidget {
  const _LegendDot({required this.color, required this.label});

  final Color color;
  final String label;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Container(
          width: 8,
          height: 8,
          decoration: BoxDecoration(color: color, shape: BoxShape.circle),
        ),
        const SizedBox(width: 6),
        Text(
          label,
          style: const TextStyle(
            fontSize: 11.5,
            color: AppColors.textSecondary,
            fontFeatures: AppTheme.tabularFigures,
          ),
        ),
      ],
    );
  }
}

class _ExportJsonDialog extends StatelessWidget {
  const _ExportJsonDialog({
    required this.jsonPayload,
    this.savedPath,
  });

  final String jsonPayload;
  final String? savedPath;

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('导出配置备份 (JSON)'),
      content: SizedBox(
        width: 480,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (savedPath != null) ...[
              Text(
                '已保存至：$savedPath',
                style: const TextStyle(
                  fontSize: 12,
                  color: AppColors.accent,
                ),
              ),
              const SizedBox(height: 10),
            ],
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 240),
              child: Container(
                width: double.infinity,
                padding: const EdgeInsets.all(10),
                decoration: BoxDecoration(
                  color: AppColors.canvas,
                  borderRadius: BorderRadius.circular(AppRadii.sm),
                  border: Border.all(color: AppColors.borderSubtle),
                ),
                child: SingleChildScrollView(
                  child: SelectableText(
                    jsonPayload,
                    style: const TextStyle(
                      fontSize: 11.5,
                      fontFamily: 'monospace',
                      color: AppColors.textSecondary,
                    ),
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('关闭'),
        ),
        FilledButton.icon(
          onPressed: () async {
            await Clipboard.setData(ClipboardData(text: jsonPayload));
            if (context.mounted) {
              ScaffoldMessenger.of(context).showSnackBar(
                const SnackBar(content: Text('已复制备份 JSON 到剪贴板')),
              );
              Navigator.of(context).pop();
            }
          },
          icon: const Icon(Icons.copy_rounded, size: 16),
          label: const Text('复制 JSON'),
        ),
      ],
    );
  }
}

class _ImportJsonDialog extends StatefulWidget {
  const _ImportJsonDialog({this.initialPayload});

  final String? initialPayload;

  @override
  State<_ImportJsonDialog> createState() => _ImportJsonDialogState();
}

class _ImportJsonDialogState extends State<_ImportJsonDialog> {
  late final TextEditingController _ctrl;

  @override
  void initState() {
    super.initState();
    _ctrl = TextEditingController(text: widget.initialPayload ?? '');
  }

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('导入配置备份 (JSON)'),
      content: SizedBox(
        width: 480,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              widget.initialPayload != null
                  ? '已自动加载本地备份文件内容，也可直接粘贴其它设备的 JSON 备份：'
                  : '请粘贴导出的 Open Music JSON 配置备份：',
              style: const TextStyle(
                fontSize: 12.5,
                color: AppColors.textSecondary,
              ),
            ),
            const SizedBox(height: 10),
            TextField(
              key: SettingsViewKeys.importJsonTextField,
              controller: _ctrl,
              maxLines: 8,
              minLines: 5,
              style: const TextStyle(fontSize: 12, fontFamily: 'monospace'),
              decoration: const InputDecoration(
                hintText: '{"version": 1, "settings": ...}',
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('取消'),
        ),
        FilledButton(
          key: SettingsViewKeys.importJsonConfirmButton,
          onPressed: () => Navigator.of(context).pop(_ctrl.text),
          child: const Text('导入恢复'),
        ),
      ],
    );
  }
}
