import 'dart:async';
import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../models/music_models.dart';
import '../services/engine_client.dart';
import '../theme/app_theme.dart';
import 'ag_components.dart';

/// Opens the Phase 3A 10-band Parametric EQ + L/R Channel Balance +
/// Real-time Frequency Response Curve + ReplayGain modal sheet.
Future<void> showEqualizerSheet(
  BuildContext context,
  OpenMusicEngineClient engine,
) {
  return showModalBottomSheet<void>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    isScrollControlled: true,
    builder: (ctx) => FractionallySizedBox(
      heightFactor: 0.88,
      child: _EqualizerSheetBody(engine: engine),
    ),
  );
}

/// Opens the compact Playback Speed picker sheet (`0.5x` – `2.0x`, pitch-preserving).
Future<void> showPlaybackSpeedSheet(
  BuildContext context,
  OpenMusicEngineClient engine,
) {
  const quickSpeeds = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

  return showModalBottomSheet<void>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    builder: (ctx) => ListenableBuilder(
      listenable: engine,
      builder: (ctx, _) {
        final speed = engine.playback.playbackSpeed.clamp(0.5, 2.0);
        return AgBottomSheetShell(
          title: '倍速播放',
          subtitle: '变速不变调 (WSOLA) · 1.0x 零损耗旁路',
          trailing: Padding(
            padding: const EdgeInsets.only(right: 8),
            child: Text(
              '${speed.toStringAsFixed(2)}x',
              style: const TextStyle(
                fontSize: 15,
                fontWeight: FontWeight.w700,
                color: AppColors.accent,
                fontFeatures: AppTheme.tabularFigures,
              ),
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 22),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  alignment: WrapAlignment.center,
                  children: quickSpeeds.map((s) {
                    final selected = (speed - s).abs() < 0.01;
                    final label = s == s.roundToDouble()
                        ? '${s.toStringAsFixed(1)}x'
                        : '${s}x';
                    return ChoiceChip(
                      label: Text(
                        label,
                        style: TextStyle(
                          fontFeatures: AppTheme.tabularFigures,
                          fontWeight:
                              selected ? FontWeight.w700 : FontWeight.w500,
                          color: selected
                              ? AppColors.pillPrimaryFg
                              : AppColors.textPrimary,
                        ),
                      ),
                      selected: selected,
                      onSelected: (_) => engine.setPlaybackSpeed(s),
                    );
                  }).toList(),
                ),
                const SizedBox(height: 16),
                Row(
                  children: [
                    IconButton(
                      tooltip: '减速 0.05x',
                      icon: const Icon(Icons.remove_circle_outline_rounded),
                      onPressed: speed <= 0.5
                          ? null
                          : () => engine.setPlaybackSpeed(
                                ((speed - 0.05) * 20).round() / 20.0,
                              ),
                    ),
                    Expanded(
                      child: Slider(
                        min: 0.5,
                        max: 2.0,
                        divisions: 30,
                        value: speed,
                        onChanged: (v) {
                          final snapped = (v * 20).round() / 20.0;
                          unawaited(engine.setPlaybackSpeed(snapped));
                        },
                      ),
                    ),
                    IconButton(
                      tooltip: '加速 0.05x',
                      icon: const Icon(Icons.add_circle_outline_rounded),
                      onPressed: speed >= 2.0
                          ? null
                          : () => engine.setPlaybackSpeed(
                                ((speed + 0.05) * 20).round() / 20.0,
                              ),
                    ),
                  ],
                ),
                const SizedBox(height: 4),
                const Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [
                    Text(
                      '0.5x',
                      style: TextStyle(
                        fontSize: 11,
                        color: AppColors.textTertiary,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                    Text(
                      '步进 0.05x · 进度条与锁屏同步',
                      style: TextStyle(
                        fontSize: 11,
                        color: AppColors.textTertiary,
                      ),
                    ),
                    Text(
                      '2.0x',
                      style: TextStyle(
                        fontSize: 11,
                        color: AppColors.textTertiary,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 14),
                const Divider(height: 1),
                const SizedBox(height: 10),
                Row(
                  children: [
                    const Text(
                      '倍速作用域',
                      style: TextStyle(
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                        color: AppColors.textSecondary,
                      ),
                    ),
                    const Spacer(),
                    Wrap(
                      spacing: 8,
                      children: [
                        ChoiceChip(
                          label: const Text('全局保持'),
                          selected: !engine.playback.dsp.speedPerTrack,
                          onSelected: (_) =>
                              unawaited(engine.setPlaybackSpeedScope(false)),
                        ),
                        ChoiceChip(
                          label: const Text('仅本曲生效'),
                          selected: engine.playback.dsp.speedPerTrack,
                          onSelected: (_) =>
                              unawaited(engine.setPlaybackSpeedScope(true)),
                        ),
                      ],
                    ),
                  ],
                ),
              ],
            ),
          ),
        );
      },
    ),
  );
}

class _EqualizerSheetBody extends StatefulWidget {
  const _EqualizerSheetBody({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  State<_EqualizerSheetBody> createState() => _EqualizerSheetBodyState();
}

class _EqualizerSheetBodyState extends State<_EqualizerSheetBody> {
  Future<void> _showSavePresetDialog(EqualizerConfig eq) async {
    final name = await showDialog<String>(
      context: context,
      builder: (_) => const _SaveEqPresetDialog(),
    );
    if (name == null || name.isEmpty) return;
    final id = 'custom_${DateTime.now().millisecondsSinceEpoch}';
    await widget.engine.saveCustomEqPreset(
      id: id,
      name: name,
      preampDb: eq.preampDb,
      bandsDb: eq.bandsDb,
    );
    await widget.engine.selectEqPreset(id);
  }

  String _formatBalance(double balance) {
    if (balance.abs() < 0.02) return '居中';
    final pct = (balance.abs() * 100).round();
    return balance < 0 ? 'L $pct%' : 'R $pct%';
  }

  String _formatDb(double db) {
    if (db.abs() < 0.05) return '0.0';
    final sign = db > 0 ? '+' : '';
    return '$sign${db.toStringAsFixed(1)}';
  }

  @override
  Widget build(BuildContext context) {
    final engine = widget.engine;
    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final dsp = engine.playback.dsp;
        final eq = dsp.equalizer;
        final rg = dsp.replayGain;

        return AgBottomSheetShell(
          title: '均衡器与音效',
          subtitle: eq.enabled
              ? '10 段 Biquad EQ · 后级软限幅保护'
              : '已旁路（点击开关启用 10 段均衡器）',
          trailing: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              TextButton(
                onPressed: () {
                  unawaited(
                    engine.setEqualizerConfig(
                      EqualizerConfig(
                        enabled: eq.enabled,
                        preampDb: 0.0,
                        bandsDb: const [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                        balance: 0.0,
                      ),
                    ),
                  );
                },
                child: const Text('重置'),
              ),
              Switch(
                value: eq.enabled,
                onChanged: (enabled) => unawaited(
                  engine.setEqualizerConfig(eq.copyWith(enabled: enabled)),
                ),
              ),
              const SizedBox(width: 6),
            ],
          ),
          child: SingleChildScrollView(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 24),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                // Real-time Frequency Response Curve Preview
                Container(
                  height: 118,
                  width: double.infinity,
                  padding: const EdgeInsets.fromLTRB(10, 10, 10, 6),
                  decoration: BoxDecoration(
                    color: AppColors.canvas,
                    borderRadius: BorderRadius.circular(AppRadii.md),
                    border: Border.all(color: AppColors.borderSubtle),
                  ),
                  child: CustomPaint(
                    painter: _EqFrequencyResponsePainter(
                      config: eq,
                      sampleRate:
                          engine.playback.currentTrack?.sampleRate ?? 48000,
                    ),
                    child: const SizedBox.expand(),
                  ),
                ),
                const SizedBox(height: 14),

                // Presets row
                SizedBox(
                  height: 36,
                  child: ListView.separated(
                    scrollDirection: Axis.horizontal,
                    itemCount: dsp.presets.length + 1,
                    separatorBuilder: (_, _) => const SizedBox(width: 8),
                    itemBuilder: (_, index) {
                      if (index == dsp.presets.length) {
                        return ActionChip(
                          avatar: const Icon(Icons.add_rounded, size: 15),
                          label: const Text('保存预设'),
                          onPressed: () => _showSavePresetDialog(eq),
                        );
                      }
                      final preset = dsp.presets[index];
                      final selected = dsp.activePresetId == preset.id;
                      return InputChip(
                        label: Text(
                          preset.name,
                          style: TextStyle(
                            fontWeight:
                                selected ? FontWeight.w600 : FontWeight.w500,
                            color: selected
                                ? AppColors.pillPrimaryFg
                                : AppColors.textPrimary,
                          ),
                        ),
                        selected: selected,
                        onSelected: (_) =>
                            unawaited(engine.selectEqPreset(preset.id)),
                        onDeleted: preset.isBuiltin
                            ? null
                            : () => unawaited(
                                  engine.deleteCustomEqPreset(preset.id),
                                ),
                        deleteIconColor: selected
                            ? AppColors.pillPrimaryFg
                            : AppColors.textTertiary,
                      );
                    },
                  ),
                ),
                const SizedBox(height: 14),

                // Preamp slider
                Row(
                  children: [
                    const Text(
                      '前置增益',
                      style: TextStyle(
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                        color: AppColors.textSecondary,
                      ),
                    ),
                    const SizedBox(width: 8),
                    Text(
                      '${_formatDb(eq.preampDb)} dB',
                      style: const TextStyle(
                        fontSize: 12,
                        color: AppColors.accent,
                        fontFeatures: AppTheme.tabularFigures,
                      ),
                    ),
                    Expanded(
                      child: Slider(
                        min: -12.0,
                        max: 12.0,
                        value: eq.preampDb.clamp(-12.0, 12.0),
                        onChanged: (v) => unawaited(
                          engine.setEqualizerConfig(
                            eq.copyWith(preampDb: v),
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 6),

                // 10-band vertical sliders
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 8,
                    vertical: 12,
                  ),
                  decoration: BoxDecoration(
                    color: AppColors.surfaceElevated,
                    borderRadius: BorderRadius.circular(AppRadii.md),
                    border: Border.all(color: AppColors.borderSubtle),
                  ),
                  child: SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    child: Row(
                      children: List.generate(
                        EqualizerConfig.frequencyLabels.length,
                        (i) {
                          final bandVal = (i < eq.bandsDb.length
                                  ? eq.bandsDb[i]
                                  : 0.0)
                              .clamp(-12.0, 12.0);
                          return SizedBox(
                            width: 44,
                            child: Column(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Text(
                                  _formatDb(bandVal),
                                  style: TextStyle(
                                    fontSize: 10.5,
                                    fontFeatures: AppTheme.tabularFigures,
                                    color: bandVal.abs() > 0.05 && eq.enabled
                                        ? AppColors.accent
                                        : AppColors.textTertiary,
                                  ),
                                ),
                                const SizedBox(height: 4),
                                SizedBox(
                                  height: 152,
                                  child: RotatedBox(
                                    quarterTurns: 3,
                                    child: SliderTheme(
                                      data: SliderTheme.of(context).copyWith(
                                        trackHeight: 3,
                                        thumbShape:
                                            const RoundSliderThumbShape(
                                          enabledThumbRadius: 6,
                                        ),
                                      ),
                                      child: Slider(
                                        min: -12.0,
                                        max: 12.0,
                                        value: bandVal,
                                        onChanged: (v) {
                                          final nextBands =
                                              List<double>.from(eq.bandsDb);
                                          while (nextBands.length < 10) {
                                            nextBands.add(0.0);
                                          }
                                          nextBands[i] = v;
                                          unawaited(
                                            engine.setEqualizerConfig(
                                              eq.copyWith(
                                                enabled: true,
                                                bandsDb: nextBands,
                                              ),
                                            ),
                                          );
                                        },
                                      ),
                                    ),
                                  ),
                                ),
                                const SizedBox(height: 4),
                                Text(
                                  EqualizerConfig.frequencyLabels[i],
                                  style: const TextStyle(
                                    fontSize: 11,
                                    fontWeight: FontWeight.w500,
                                    color: AppColors.textSecondary,
                                    fontFeatures: AppTheme.tabularFigures,
                                  ),
                                ),
                              ],
                            ),
                          );
                        },
                      ),
                    ),
                  ),
                ),
                const SizedBox(height: 16),

                // L/R Channel Balance
                Container(
                  padding: const EdgeInsets.fromLTRB(14, 12, 14, 8),
                  decoration: BoxDecoration(
                    color: AppColors.surfaceElevated,
                    borderRadius: BorderRadius.circular(AppRadii.md),
                    border: Border.all(color: AppColors.borderSubtle),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          const Icon(
                            Icons.hearing_rounded,
                            size: 16,
                            color: AppColors.textSecondary,
                          ),
                          const SizedBox(width: 6),
                          const Text(
                            '左右声道平衡',
                            style: TextStyle(
                              fontSize: 13,
                              fontWeight: FontWeight.w600,
                              color: AppColors.textPrimary,
                            ),
                          ),
                          const Spacer(),
                          GestureDetector(
                            onTap: () => unawaited(
                              engine.setEqualizerConfig(
                                eq.copyWith(balance: 0.0),
                              ),
                            ),
                            child: Text(
                              _formatBalance(eq.balance),
                              style: TextStyle(
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                                color: eq.balance.abs() >= 0.02
                                    ? AppColors.accent
                                    : AppColors.textSecondary,
                                fontFeatures: AppTheme.tabularFigures,
                              ),
                            ),
                          ),
                        ],
                      ),
                      Row(
                        children: [
                          const Text(
                            'L',
                            style: TextStyle(
                              fontSize: 11.5,
                              color: AppColors.textTertiary,
                            ),
                          ),
                          Expanded(
                            child: Slider(
                              min: -1.0,
                              max: 1.0,
                              value: eq.balance.clamp(-1.0, 1.0),
                              onChanged: (v) => unawaited(
                                engine.setEqualizerConfig(
                                  eq.copyWith(
                                    balance: v.abs() < 0.03 ? 0.0 : v,
                                  ),
                                ),
                              ),
                            ),
                          ),
                          const Text(
                            'R',
                            style: TextStyle(
                              fontSize: 11.5,
                              color: AppColors.textTertiary,
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: 14),

                // ReplayGain section
                Container(
                  padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
                  decoration: BoxDecoration(
                    color: AppColors.surfaceElevated,
                    borderRadius: BorderRadius.circular(AppRadii.md),
                    border: Border.all(color: AppColors.borderSubtle),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          const Icon(
                            Icons.equalizer_rounded,
                            size: 16,
                            color: AppColors.textSecondary,
                          ),
                          const SizedBox(width: 6),
                          const Expanded(
                            child: Text(
                              '音量均衡 (ReplayGain)',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                                color: AppColors.textPrimary,
                              ),
                            ),
                          ),
                          const SizedBox(width: 8),
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              const Text(
                                '防削波',
                                style: TextStyle(
                                  fontSize: 11.5,
                                  color: AppColors.textSecondary,
                                ),
                              ),
                              Switch(
                                value: rg.preventClipping,
                                onChanged: (v) => unawaited(
                                  engine.setReplayGainConfig(
                                    rg.copyWith(preventClipping: v),
                                  ),
                                ),
                              ),
                            ],
                          ),
                        ],
                      ),
                      const SizedBox(height: 6),
                      Wrap(
                        spacing: 8,
                        children: ReplayGainMode.values.map((m) {
                          final selected = rg.mode == m;
                          return ChoiceChip(
                            label: Text(
                              m.label,
                              style: TextStyle(
                                fontWeight: selected
                                    ? FontWeight.w600
                                    : FontWeight.w500,
                                color: selected
                                    ? AppColors.pillPrimaryFg
                                    : AppColors.textPrimary,
                              ),
                            ),
                            selected: selected,
                            onSelected: (_) => unawaited(
                              engine.setReplayGainConfig(
                                rg.copyWith(mode: m),
                              ),
                            ),
                          );
                        }).toList(),
                      ),
                      const SizedBox(height: 6),
                      Row(
                        children: [
                          const Text(
                            '前置增益',
                            style: TextStyle(
                              fontSize: 12,
                              color: AppColors.textSecondary,
                            ),
                          ),
                          const SizedBox(width: 8),
                          Text(
                            '${_formatDb(rg.preampDb)} dB',
                            style: const TextStyle(
                              fontSize: 11.5,
                              color: AppColors.accent,
                              fontFeatures: AppTheme.tabularFigures,
                            ),
                          ),
                          Expanded(
                            child: Slider(
                              min: -12.0,
                              max: 12.0,
                              value: rg.preampDb.clamp(-12.0, 12.0),
                              onChanged: (v) => unawaited(
                                engine.setReplayGainConfig(
                                  rg.copyWith(preampDb: v),
                                ),
                              ),
                            ),
                          ),
                        ],
                      ),
                      Row(
                        children: [
                          const Text(
                            '无标签兜底',
                            style: TextStyle(
                              fontSize: 12,
                              color: AppColors.textSecondary,
                            ),
                          ),
                          const SizedBox(width: 8),
                          Text(
                            '${_formatDb(rg.fallbackPreampDb)} dB',
                            style: const TextStyle(
                              fontSize: 11.5,
                              color: AppColors.accent,
                              fontFeatures: AppTheme.tabularFigures,
                            ),
                          ),
                          Expanded(
                            child: Slider(
                              min: -12.0,
                              max: 6.0,
                              value: rg.fallbackPreampDb.clamp(-12.0, 6.0),
                              onChanged: (v) => unawaited(
                                engine.setReplayGainConfig(
                                  rg.copyWith(fallbackPreampDb: v),
                                ),
                              ),
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: 14),

                // Resampler quality toggle
                Container(
                  padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
                  decoration: BoxDecoration(
                    color: AppColors.surfaceElevated,
                    borderRadius: BorderRadius.circular(AppRadii.md),
                    border: Border.all(color: AppColors.borderSubtle),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const Row(
                        children: [
                          Icon(
                            Icons.waves_rounded,
                            size: 16,
                            color: AppColors.textSecondary,
                          ),
                          SizedBox(width: 6),
                          Text(
                            '重采样质量',
                            style: TextStyle(
                              fontSize: 13,
                              fontWeight: FontWeight.w600,
                              color: AppColors.textPrimary,
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: 8),
                      Wrap(
                        spacing: 8,
                        children: [
                          ChoiceChip(
                            label: const Text('高质量 Sinc (Rubato)'),
                            selected: dsp.highQualityResampler,
                            onSelected: (_) => unawaited(
                              engine.setHighQualityResampler(true),
                            ),
                          ),
                          ChoiceChip(
                            label: const Text('省电快速重采样'),
                            selected: !dsp.highQualityResampler,
                            onSelected: (_) => unawaited(
                              engine.setHighQualityResampler(false),
                            ),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

class _SaveEqPresetDialog extends StatefulWidget {
  const _SaveEqPresetDialog();

  @override
  State<_SaveEqPresetDialog> createState() => _SaveEqPresetDialogState();
}

class _SaveEqPresetDialogState extends State<_SaveEqPresetDialog> {
  final TextEditingController _ctrl = TextEditingController();

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('保存自定义 EQ 预设'),
      content: TextField(
        controller: _ctrl,
        autofocus: true,
        decoration: const InputDecoration(
          labelText: '预设名称',
          hintText: '例如：我的耳机调音',
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: () => Navigator.pop(context, _ctrl.text.trim()),
          child: const Text('保存'),
        ),
      ],
    );
  }
}

class _EqFrequencyResponsePainter extends CustomPainter {
  const _EqFrequencyResponsePainter({
    required this.config,
    required this.sampleRate,
  });

  final EqualizerConfig config;
  final int sampleRate;

  double _biquadMagSq(
    double b0,
    double b1,
    double b2,
    double a0,
    double a1,
    double a2,
    double omega,
  ) {
    final inv = a0.abs() > 1e-12 ? 1.0 / a0 : 0.0;
    final nb0 = b0 * inv;
    final nb1 = b1 * inv;
    final nb2 = b2 * inv;
    final na1 = a1 * inv;
    final na2 = a2 * inv;
    final cos1 = math.cos(omega);
    final sin1 = math.sin(omega);
    final cos2 = math.cos(2.0 * omega);
    final sin2 = math.sin(2.0 * omega);
    final numRe = nb0 + nb1 * cos1 + nb2 * cos2;
    final numIm = -(nb1 * sin1 + nb2 * sin2);
    final denRe = 1.0 + na1 * cos1 + na2 * cos2;
    final denIm = -(na1 * sin1 + na2 * sin2);
    final num = numRe * numRe + numIm * numIm;
    final den = math.max(denRe * denRe + denIm * denIm, 1e-24);
    return num / den;
  }

  double _responseDb(double freqHz) {
    if (!config.enabled || sampleRate <= 0) return 0.0;
    final sr = sampleRate.toDouble();
    final omega = 2.0 * math.pi * freqHz / sr;
    var magSq = 1.0;

    for (var i = 0; i < EqualizerConfig.frequenciesHz.length; i++) {
      final fc = EqualizerConfig.frequenciesHz[i];
      final gainDb = i < config.bandsDb.length ? config.bandsDb[i] : 0.0;
      if (gainDb.abs() < 1e-4 || fc >= 0.49 * sr) continue;
      final a = math.pow(10.0, gainDb / 40.0).toDouble();
      final w0 = 2.0 * math.pi * fc / sr;
      final sinW0 = math.sin(w0);
      final cosW0 = math.cos(w0);
      if (i == 0) {
        final alpha = (sinW0 / 2.0) * math.sqrt(2.0);
        final tsa = 2.0 * math.sqrt(a) * alpha;
        magSq *= _biquadMagSq(
          a * ((a + 1) - (a - 1) * cosW0 + tsa),
          2 * a * ((a - 1) - (a + 1) * cosW0),
          a * ((a + 1) - (a - 1) * cosW0 - tsa),
          (a + 1) + (a - 1) * cosW0 + tsa,
          -2 * ((a - 1) + (a + 1) * cosW0),
          (a + 1) + (a - 1) * cosW0 - tsa,
          omega,
        );
      } else if (i == EqualizerConfig.frequenciesHz.length - 1) {
        final alpha = (sinW0 / 2.0) * math.sqrt(2.0);
        final tsa = 2.0 * math.sqrt(a) * alpha;
        magSq *= _biquadMagSq(
          a * ((a + 1) + (a - 1) * cosW0 + tsa),
          -2 * a * ((a - 1) + (a + 1) * cosW0),
          a * ((a + 1) + (a - 1) * cosW0 - tsa),
          (a + 1) - (a - 1) * cosW0 + tsa,
          2 * ((a - 1) - (a + 1) * cosW0),
          (a + 1) - (a - 1) * cosW0 - tsa,
          omega,
        );
      } else {
        final alpha = sinW0 / (2.0 * 1.41);
        magSq *= _biquadMagSq(
          1 + alpha * a,
          -2 * cosW0,
          1 - alpha * a,
          1 + alpha / a,
          -2 * cosW0,
          1 - alpha / a,
          omega,
        );
      }
    }
    return 10.0 * (math.log(math.max(magSq, 1e-24)) / math.ln10) +
        config.preampDb;
  }

  @override
  void paint(Canvas canvas, Size size) {
    final w = size.width;
    final h = size.height;
    final midY = h * 0.5;
    final gridPaint = Paint()
      ..color = Colors.white.withValues(alpha: 0.08)
      ..strokeWidth = 1;
    final zeroPaint = Paint()
      ..color = Colors.white.withValues(alpha: 0.16)
      ..strokeWidth = 1;

    // Horizontal grid lines (-12, 0, +12 dB)
    canvas.drawLine(Offset(0, h * 0.12), Offset(w, h * 0.12), gridPaint);
    canvas.drawLine(Offset(0, midY), Offset(w, midY), zeroPaint);
    canvas.drawLine(Offset(0, h * 0.88), Offset(w, h * 0.88), gridPaint);

    // Log-spaced frequency curve (20 Hz .. 20 kHz)
    const minFreq = 20.0;
    const maxFreq = 20000.0;
    final logRatio = math.log(maxFreq / minFreq);
    const steps = 96;
    const maxDbDisplay = 15.0;

    final path = Path();
    final fillPath = Path();
    for (var s = 0; s <= steps; s++) {
      final t = s / steps;
      final freq = minFreq * math.exp(t * logRatio);
      final db = _responseDb(freq).clamp(-maxDbDisplay, maxDbDisplay);
      final x = t * w;
      final y = midY - (db / maxDbDisplay) * (h * 0.42);
      if (s == 0) {
        path.moveTo(x, y);
        fillPath.moveTo(x, midY);
        fillPath.lineTo(x, y);
      } else {
        path.lineTo(x, y);
        fillPath.lineTo(x, y);
      }
    }
    fillPath.lineTo(w, midY);
    fillPath.close();

    final accent = config.enabled ? AppColors.accent : AppColors.textTertiary;
    final fillPaint = Paint()
      ..shader = LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        colors: [
          accent.withValues(alpha: 0.28),
          accent.withValues(alpha: 0.04),
        ],
      ).createShader(Rect.fromLTWH(0, 0, w, h));
    canvas.drawPath(fillPath, fillPaint);

    final strokePaint = Paint()
      ..color = accent
      ..strokeWidth = 2.0
      ..style = PaintingStyle.stroke
      ..strokeCap = StrokeCap.round
      ..strokeJoin = StrokeJoin.round;
    canvas.drawPath(path, strokePaint);
  }

  @override
  bool shouldRepaint(covariant _EqFrequencyResponsePainter oldDelegate) {
    return oldDelegate.config != config || oldDelegate.sampleRate != sampleRate;
  }
}
