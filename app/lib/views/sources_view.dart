import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:url_launcher/url_launcher.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../services/oauth_bridge.dart';
import '../theme/app_theme.dart';
import '../widgets/ag_components.dart';

/// Opens the Source Setup Wizard adaptively:
/// - Mobile (`< 720px`): spacious full-width iOS-style bottom sheet.
/// - Desktop (`>= 720px`): refined centered dialog.
Future<void> showSourceSetupWizard(
  BuildContext context,
  OpenMusicEngineClient engine, {
  OAuthAuthenticator oauthAuthenticator = const DefaultOAuthAuthenticator(),
  bool? isIOSOverride,
}) {
  final isWide = MediaQuery.of(context).size.width >= 720;
  if (isWide) {
    return showDialog<void>(
      context: context,
      builder: (_) => SourceSetupWizardDialog(
        engine: engine,
        oauthAuthenticator: oauthAuthenticator,
        isIOSOverride: isIOSOverride,
      ),
    );
  }

  return showModalBottomSheet<void>(
    context: context,
    useRootNavigator: true,
    backgroundColor: Colors.transparent,
    isScrollControlled: true,
    builder: (sheetCtx) => Padding(
      padding: EdgeInsets.only(
        bottom: MediaQuery.of(sheetCtx).viewInsets.bottom,
      ),
      child: ConstrainedBox(
        constraints: BoxConstraints(
          maxHeight: MediaQuery.of(sheetCtx).size.height * 0.86,
        ),
        child: SourceSetupWizardDialog(
          engine: engine,
          oauthAuthenticator: oauthAuthenticator,
          isIOSOverride: isIOSOverride,
          asBottomSheet: true,
        ),
      ),
    ),
  );
}

/// Single-scroll Antigravity-styled Sources Management page (`/sources`).
class SourcesView extends ConsumerWidget {
  const SourcesView({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;
    final hPad = isWide ? 24.0 : 16.0;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final activeScan = engine.activeScan;
        final sources = engine.sources;
        final trackTotal = engine.tracks.length;
        final topInset = MediaQuery.paddingOf(context).top;

        return AgTopSafeScrollFrame(
          child: CustomScrollView(
            slivers: [
              // Header
              SliverToBoxAdapter(
                child: Padding(
                  padding: EdgeInsets.fromLTRB(
                    hPad,
                    topInset + (isWide ? 18 : 8),
                    hPad,
                    12,
                  ),
                child: Row(
                  children: [
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          const Text(
                            '音源',
                            style: TextStyle(
                              fontSize: 23,
                              fontWeight: FontWeight.w700,
                              letterSpacing: -0.45,
                              color: AppColors.textPrimary,
                            ),
                          ),
                          const SizedBox(height: 2),
                          Text(
                            '${sources.length} 个已连接音源 · 共 $trackTotal 首曲目',
                            style: const TextStyle(
                              fontSize: 12,
                              color: AppColors.textSecondary,
                              fontFeatures: AppTheme.tabularFigures,
                            ),
                          ),
                        ],
                      ),
                    ),
                    FilledButton.icon(
                      onPressed: () => showSourceSetupWizard(context, engine),
                      icon: const Icon(Icons.add_rounded, size: 18),
                      label: const Text('添加音源'),
                    ),
                  ],
                ),
              ),
            ),

            // Active / Completed Scan Progress Card
            if (activeScan != null)
              SliverToBoxAdapter(
                child: Padding(
                  padding: EdgeInsets.fromLTRB(hPad, 0, hPad, 14),
                  child: _ScanProgressCard(progress: activeScan),
                ),
              ),

            // Connected Sources Section Header
            SliverToBoxAdapter(
              child: Padding(
                padding: EdgeInsets.fromLTRB(hPad, 2, hPad, 8),
                child: const Text(
                  '已连接音源',
                  style: TextStyle(
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                    letterSpacing: 0.4,
                    color: AppColors.textTertiary,
                  ),
                ),
              ),
            ),

            if (sources.isEmpty)
              SliverToBoxAdapter(
                child: Padding(
                  padding: EdgeInsets.symmetric(horizontal: hPad, vertical: 16),
                  child: Container(
                    padding: const EdgeInsets.all(24),
                    decoration: BoxDecoration(
                      color: AppColors.surface,
                      borderRadius: BorderRadius.circular(AppRadii.lg),
                      border: Border.all(color: AppColors.borderSubtle),
                    ),
                    child: Column(
                      children: [
                        const Icon(
                          Icons.cloud_outlined,
                          size: 32,
                          color: AppColors.textTertiary,
                        ),
                        const SizedBox(height: 10),
                        const Text(
                          '暂无音源 — 点击右上角“添加音源”打开配置向导',
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            fontSize: 13.5,
                            color: AppColors.textSecondary,
                          ),
                        ),
                        const SizedBox(height: 14),
                        FilledButton(
                          onPressed: () =>
                              showSourceSetupWizard(context, engine),
                          child: const Text('立即配置音源'),
                        ),
                      ],
                    ),
                  ),
                ),
              )
            else
              SliverPadding(
                padding: EdgeInsets.symmetric(horizontal: hPad),
                sliver: SliverList.separated(
                  itemCount: sources.length,
                  separatorBuilder: (_, _) => const SizedBox(height: 10),
                  itemBuilder: (context, index) {
                    final src = sources[index];
                    return _SourceCard(
                      source: src,
                      icon: _iconForKind(src.kind),
                      onOpen: src.kind == SourceKind.youtube
                          ? null
                          : () => context.push(
                                '/source/${Uri.encodeComponent(src.id)}',
                              ),
                      onScan: () async {
                        try {
                          await engine.scanSource(src.id);
                        } catch (e) {
                          if (context.mounted) {
                            ScaffoldMessenger.of(context).showSnackBar(
                              SnackBar(content: Text('扫描失败: $e')),
                            );
                          }
                        }
                      },
                      onDelete: () async {
                        final confirmed = await showConfirmDeleteDialog(
                          context,
                          title: '删除音源',
                          message:
                              '确定要删除音源「${src.name}」吗？这将移除该音源下已索引的 ${src.trackCount} 首曲目记录（不会删除原始音频文件）。',
                        );
                        if (confirmed) {
                          await engine.deleteSource(src.id);
                        }
                      },
                    );
                  },
                ),
              ),

            // YouTube Playback Strategy Card (inside scroll flow, never clips sources)
            if (engine.isYouTubeEnabled) ...[
              SliverToBoxAdapter(
                child: Padding(
                  padding: EdgeInsets.fromLTRB(hPad, 20, hPad, 8),
                  child: const Text(
                    'YouTube 播放方式',
                    style: TextStyle(
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                      letterSpacing: 0.4,
                      color: AppColors.textTertiary,
                    ),
                  ),
                ),
              ),
              SliverToBoxAdapter(
                child: Padding(
                  padding: EdgeInsets.symmetric(horizontal: hPad),
                  child: _YouTubePlaybackModeCard(engine: engine),
                ),
              ),
            ],

            // Compact Capabilities Footer
            SliverToBoxAdapter(
              child: Padding(
                padding: EdgeInsets.fromLTRB(hPad, 20, hPad, 32),
                child: Text(
                  '支持 Local · WebDAV NAS · Google Drive / OneDrive / Dropbox (OAuth2 PKCE) · S3 Compatible${engine.isYouTubeEnabled ? " · YouTube Playlists" : ""}',
                  style: const TextStyle(
                    fontSize: 11.5,
                    color: AppColors.textTertiary,
                    height: 1.45,
                  ),
                ),
              ),
            ),
            ],
          ),
        );
      },
    );
  }

  IconData _iconForKind(SourceKind kind) {
    switch (kind) {
      case SourceKind.local:
        return Icons.folder_rounded;
      case SourceKind.webdav:
        return Icons.dns_rounded;
      case SourceKind.googleDrive:
      case SourceKind.oneDrive:
      case SourceKind.dropbox:
        return Icons.cloud_queue_rounded;
      case SourceKind.s3:
        return Icons.storage_rounded;
      case SourceKind.youtube:
        return Icons.smart_display_rounded;
    }
  }
}

class _SourceCard extends StatelessWidget {
  const _SourceCard({
    required this.source,
    required this.icon,
    this.onOpen,
    required this.onScan,
    required this.onDelete,
  });

  final MusicSource source;
  final IconData icon;
  final VoidCallback? onOpen;
  final VoidCallback? onScan;
  final VoidCallback onDelete;

  @override
  Widget build(BuildContext context) {
    final isYt = source.kind == SourceKind.youtube;
    final card = Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(AppRadii.lg),
        border: Border.all(color: AppColors.borderSubtle),
      ),
      child: Row(
        children: [
          Container(
            width: 42,
            height: 42,
            decoration: BoxDecoration(
              color: isYt
                  ? AppColors.youtubeSurface
                  : AppColors.surfaceElevated,
              borderRadius: BorderRadius.circular(AppRadii.md),
              border: Border.all(color: AppColors.borderSubtle),
            ),
            child: Icon(
              icon,
              size: 20,
              color: isYt ? AppColors.youtubeTint : AppColors.textPrimary,
            ),
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  source.name,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 14.5,
                    fontWeight: FontWeight.w600,
                    color: AppColors.textPrimary,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  '${source.kind.label} · ${source.endpoint}',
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
          const SizedBox(width: 8),
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
            decoration: BoxDecoration(
              color: AppColors.surfaceElevated,
              borderRadius: BorderRadius.circular(AppRadii.xs),
            ),
            child: Text(
              '${source.trackCount} 首',
              style: const TextStyle(
                fontSize: 11.5,
                color: AppColors.textSecondary,
                fontFeatures: AppTheme.tabularFigures,
              ),
            ),
          ),
          if (onScan != null)
            IconButton(
              tooltip: isYt ? '同步歌单' : '扫描音源',
              visualDensity: VisualDensity.compact,
              icon: const Icon(Icons.refresh_rounded, size: 19),
              onPressed: onScan,
            ),
          IconButton(
            tooltip: '删除音源',
            visualDensity: VisualDensity.compact,
            icon: const Icon(Icons.delete_outline_rounded, size: 19),
            onPressed: onDelete,
          ),
        ],
      ),
    );
    if (onOpen == null) return card;
    return InkWell(
      onTap: onOpen,
      borderRadius: BorderRadius.circular(AppRadii.lg),
      child: card,
    );
  }
}

class _ScanProgressCard extends StatelessWidget {
  const _ScanProgressCard({required this.progress});

  final ScanProgressModel progress;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(AppRadii.lg),
        border: Border.all(
          color: progress.isDone
              ? AppColors.borderSubtle
              : AppColors.accent.withValues(alpha: 0.4),
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Icon(
                progress.isDone
                    ? Icons.check_circle_outline_rounded
                    : Icons.sync_rounded,
                size: 17,
                color: AppColors.accent,
              ),
              const SizedBox(width: 8),
              Text(
                progress.isDone ? '扫描完成' : '正在增量扫描曲库...',
                style: const TextStyle(
                  fontSize: 13.5,
                  fontWeight: FontWeight.w600,
                  color: AppColors.textPrimary,
                ),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Text(
                  '已扫 ${progress.scannedFiles} · 更新 ${progress.updatedTracks} · 跳过 ${progress.skippedFiles} · 失败 ${progress.failedFiles}',
                  maxLines: 1,
                  textAlign: TextAlign.end,
                  overflow: TextOverflow.ellipsis,
                  style: const TextStyle(
                    fontSize: 11.5,
                    color: AppColors.textSecondary,
                    fontFeatures: AppTheme.tabularFigures,
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          ClipRRect(
            borderRadius: BorderRadius.circular(3),
            child: LinearProgressIndicator(
              value: progress.isDone ? 1.0 : null,
              minHeight: 3,
              backgroundColor: Colors.white.withValues(alpha: 0.08),
              color: AppColors.accent,
            ),
          ),
          if (progress.currentPath != null) ...[
            const SizedBox(height: 6),
            Text(
              progress.currentPath!,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: const TextStyle(
                fontSize: 11,
                color: AppColors.textTertiary,
              ),
            ),
          ],
        ],
      ),
    );
  }
}

/// Source Setup Wizard supporting both Desktop Dialog (`asBottomSheet: false`)
/// and full-width iOS Bottom Sheet (`asBottomSheet: true`).
class SourceSetupWizardDialog extends StatefulWidget {
  const SourceSetupWizardDialog({
    super.key,
    required this.engine,
    this.oauthAuthenticator = const DefaultOAuthAuthenticator(),
    this.isIOSOverride,
    this.asBottomSheet = false,
  });

  final OpenMusicEngineClient engine;
  final OAuthAuthenticator oauthAuthenticator;
  final bool? isIOSOverride;
  final bool asBottomSheet;

  @override
  State<SourceSetupWizardDialog> createState() =>
      _SourceSetupWizardDialogState();
}

class _SourceSetupWizardDialogState extends State<SourceSetupWizardDialog> {
  SourceKind _kind = SourceKind.local;
  bool _submitting = false;
  bool _redirectEditedManually = false;
  String? _error;

  bool get _isIOS => widget.isIOSOverride ?? (!kIsWeb && Platform.isIOS);

  // Common / Local / WebDAV
  final _nameCtrl = TextEditingController(text: 'My Music Source');
  final _localPathCtrl = TextEditingController(text: '/Music');
  final _webdavUrlCtrl = TextEditingController(
    text: 'https://nas.example.com/dav',
  );
  final _webdavUserCtrl = TextEditingController();
  final _webdavPassCtrl = TextEditingController();

  // Cloud PKCE (no hardcoded client_secret)
  final _clientIdCtrl = TextEditingController();
  final _redirectUriCtrl = TextEditingController(
    text: OAuthRedirectHelper.defaultDesktopRedirectUri,
  );
  final _cloudRootCtrl = TextEditingController();
  final _authCodeCtrl = TextEditingController();
  final _returnedStateCtrl = TextEditingController();
  CloudOAuthStart? _pkceSession;

  void _syncRecommendedRedirectUri({bool force = false}) {
    if (_redirectEditedManually && !force) return;
    if (_kind != SourceKind.googleDrive &&
        _kind != SourceKind.oneDrive &&
        _kind != SourceKind.dropbox) {
      return;
    }
    final recommended = OAuthRedirectHelper.recommendedRedirectUri(
      kind: _kind,
      isIOS: _isIOS,
      clientId: _clientIdCtrl.text,
    );
    if (_redirectUriCtrl.text != recommended) {
      _redirectUriCtrl.text = recommended;
    }
  }

  // S3
  final _s3EndpointCtrl = TextEditingController(
    text: 'https://s3.amazonaws.com',
  );
  final _s3RegionCtrl = TextEditingController(text: 'us-east-1');
  final _s3BucketCtrl = TextEditingController();
  final _s3PrefixCtrl = TextEditingController();
  final _s3AccessKeyCtrl = TextEditingController();
  final _s3SecretKeyCtrl = TextEditingController();
  bool _s3PathStyle = true;

  // YouTube
  final _ytUrlCtrl = TextEditingController();

  @override
  void dispose() {
    _nameCtrl.dispose();
    _localPathCtrl.dispose();
    _webdavUrlCtrl.dispose();
    _webdavUserCtrl.dispose();
    _webdavPassCtrl.dispose();
    _clientIdCtrl.dispose();
    _redirectUriCtrl.dispose();
    _cloudRootCtrl.dispose();
    _authCodeCtrl.dispose();
    _returnedStateCtrl.dispose();
    _s3EndpointCtrl.dispose();
    _s3RegionCtrl.dispose();
    _s3BucketCtrl.dispose();
    _s3PrefixCtrl.dispose();
    _s3AccessKeyCtrl.dispose();
    _s3SecretKeyCtrl.dispose();
    _ytUrlCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final formBody = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        DropdownButtonFormField<SourceKind>(
          initialValue: _kind,
          dropdownColor: AppColors.surfaceElevated,
          decoration: const InputDecoration(
            labelText: '音源类型',
          ),
          items: SourceKind.values
              .map(
                (k) => DropdownMenuItem(value: k, child: Text(k.label)),
              )
              .toList(),
          onChanged: _submitting
              ? null
              : (v) {
                  if (v != null) {
                    setState(() {
                      _kind = v;
                      _error = null;
                      _pkceSession = null;
                      _redirectEditedManually = false;
                      _syncRecommendedRedirectUri(force: true);
                    });
                  }
                },
        ),
        const SizedBox(height: 12),
        TextField(
          controller: _nameCtrl,
          decoration: const InputDecoration(
            labelText: '显示名称',
          ),
        ),
        const SizedBox(height: 12),
        ..._buildFieldsForKind(),
        if (_error != null) ...[
          const SizedBox(height: 12),
          Container(
            width: double.infinity,
            padding: const EdgeInsets.all(10),
            decoration: BoxDecoration(
              color: AppColors.danger.withValues(alpha: 0.12),
              borderRadius: BorderRadius.circular(AppRadii.md),
              border: Border.all(
                color: AppColors.danger.withValues(alpha: 0.35),
              ),
            ),
            child: Text(
              _error!,
              style: const TextStyle(fontSize: 12.5, color: AppColors.danger),
            ),
          ),
        ],
      ],
    );

    if (widget.asBottomSheet) {
      return AgBottomSheetShell(
        title: '音源配置向导',
        subtitle: '支持本地、WebDAV、云盘 PKCE 与 S3',
        trailing: IconButton(
          tooltip: '关闭',
          icon: const Icon(Icons.close_rounded, size: 20),
          onPressed: _submitting ? null : () => Navigator.pop(context),
        ),
        child: SingleChildScrollView(
          padding: const EdgeInsets.fromLTRB(20, 14, 20, 20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              formBody,
              const SizedBox(height: 18),
              Row(
                children: [
                  Expanded(
                    child: OutlinedButton(
                      onPressed:
                          _submitting ? null : () => Navigator.pop(context),
                      child: const Text('取消'),
                    ),
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    flex: 2,
                    child: FilledButton(
                      onPressed: _submitting ? null : _submit,
                      child: Text(_primaryButtonLabel()),
                    ),
                  ),
                ],
              ),
            ],
          ),
        ),
      );
    }

    return AlertDialog(
      title: const Text('音源配置向导'),
      content: SizedBox(
        width: 480,
        child: SingleChildScrollView(child: formBody),
      ),
      actions: [
        TextButton(
          onPressed: _submitting ? null : () => Navigator.pop(context),
          child: const Text('取消'),
        ),
        FilledButton(
          onPressed: _submitting ? null : _submit,
          child: Text(_primaryButtonLabel()),
        ),
      ],
    );
  }

  String _primaryButtonLabel() {
    if (_kind == SourceKind.googleDrive ||
        _kind == SourceKind.oneDrive ||
        _kind == SourceKind.dropbox) {
      return _pkceSession == null ? '生成 PKCE 授权链接' : '完成 OAuth 授权';
    }
    if (_kind == SourceKind.youtube) {
      return '导入歌单';
    }
    return '保存并连接';
  }

  List<Widget> _buildFieldsForKind() {
    switch (_kind) {
      case SourceKind.local:
        return [
          TextField(
            controller: _localPathCtrl,
            decoration: const InputDecoration(labelText: '本地文件夹路径'),
          ),
        ];
      case SourceKind.webdav:
        return [
          TextField(
            controller: _webdavUrlCtrl,
            decoration: const InputDecoration(labelText: 'WebDAV 地址'),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _webdavUserCtrl,
            decoration: const InputDecoration(labelText: '用户名 (可选)'),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _webdavPassCtrl,
            obscureText: true,
            decoration: const InputDecoration(labelText: '密码 (可选)'),
          ),
        ];
      case SourceKind.googleDrive:
      case SourceKind.oneDrive:
      case SourceKind.dropbox:
        return [
          TextField(
            controller: _clientIdCtrl,
            onChanged: (_) => _syncRecommendedRedirectUri(),
            decoration: const InputDecoration(
              labelText: '自有 OAuth Client ID (PKCE 无 client_secret)',
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _redirectUriCtrl,
            onChanged: (_) => _redirectEditedManually = true,
            decoration: InputDecoration(
              labelText: 'Redirect URI',
              helperText: _isIOS && _kind == SourceKind.googleDrive
                  ? '填入 iOS Client ID 后会自动生成 Google 回调地址'
                  : null,
              helperMaxLines: 3,
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _cloudRootCtrl,
            decoration: const InputDecoration(
              labelText: '根路径 / Folder ID (可选)',
            ),
          ),
          const SizedBox(height: 14),
          SizedBox(
            width: double.infinity,
            child: FilledButton.icon(
              onPressed: _submitting ? null : _oneTapCloudLogin,
              icon: const Icon(Icons.login_rounded, size: 18),
              label: Text(
                _isIOS ? '一键自动登录（推荐）' : '一键浏览器登录（自动回传）',
              ),
            ),
          ),
          if (_pkceSession != null) ...[
            const SizedBox(height: 12),
            Container(
              padding: const EdgeInsets.all(12),
              decoration: BoxDecoration(
                color: AppColors.surfaceElevated,
                borderRadius: BorderRadius.circular(AppRadii.md),
                border: Border.all(color: AppColors.borderSubtle),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    '1. 在浏览器完成授权，然后粘贴回调 Authorization Code：',
                    style: TextStyle(
                      fontWeight: FontWeight.w600,
                      fontSize: 12.5,
                      color: AppColors.textPrimary,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      OutlinedButton.icon(
                        onPressed: () {
                          final uri =
                              Uri.tryParse(_pkceSession!.authorizeUrl);
                          if (uri != null) {
                            launchUrl(
                              uri,
                              mode: LaunchMode.externalApplication,
                            );
                          }
                        },
                        icon: const Icon(Icons.open_in_new, size: 15),
                        label: const Text('打开授权页'),
                      ),
                      TextButton.icon(
                        onPressed: () {
                          Clipboard.setData(
                            ClipboardData(text: _pkceSession!.authorizeUrl),
                          );
                        },
                        icon: const Icon(Icons.copy, size: 15),
                        label: const Text('复制链接'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
            const SizedBox(height: 10),
            TextField(
              controller: _authCodeCtrl,
              decoration: const InputDecoration(
                labelText: 'Authorization Code (或完整回调 URL)',
              ),
            ),
            const SizedBox(height: 10),
            TextField(
              controller: _returnedStateCtrl,
              decoration: const InputDecoration(
                labelText: 'State (自动匹配当前会话)',
              ),
            ),
          ],
        ];
      case SourceKind.s3:
        return [
          TextField(
            controller: _s3EndpointCtrl,
            decoration: const InputDecoration(labelText: 'S3 Endpoint'),
          ),
          const SizedBox(height: 10),
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _s3RegionCtrl,
                  decoration: const InputDecoration(labelText: 'Region'),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  controller: _s3BucketCtrl,
                  decoration: const InputDecoration(labelText: 'Bucket'),
                ),
              ),
            ],
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _s3PrefixCtrl,
            decoration: const InputDecoration(labelText: 'Prefix (可选)'),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _s3AccessKeyCtrl,
            decoration: const InputDecoration(labelText: 'Access Key ID'),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _s3SecretKeyCtrl,
            obscureText: true,
            decoration: const InputDecoration(
              labelText: 'Secret Access Key (仅存安全凭据库)',
            ),
          ),
          const SizedBox(height: 4),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text(
              'Path-Style URL (MinIO / R2 / 兼容对象存储)',
              style: TextStyle(fontSize: 13),
            ),
            value: _s3PathStyle,
            onChanged: (v) => setState(() => _s3PathStyle = v),
          ),
        ];
      case SourceKind.youtube:
        return [
          TextField(
            controller: _ytUrlCtrl,
            decoration: const InputDecoration(
              labelText: 'YouTube Playlist URL 或 ID',
              hintText: 'https://www.youtube.com/playlist?list=PL...',
            ),
          ),
          if (!widget.engine.isYouTubeEnabled) ...[
            const SizedBox(height: 8),
            const Text(
              '当前构建未启用 youtube-source Feature。',
              style: TextStyle(color: AppColors.hiResGold, fontSize: 12.5),
            ),
          ],
        ];
    }
  }

  Future<void> _oneTapCloudLogin() async {
    final clientId = _clientIdCtrl.text.trim();
    if (clientId.isEmpty) {
      setState(() => _error = '请先填写 OAuth Client ID');
      return;
    }

    _syncRecommendedRedirectUri();
    final redirectUri = _redirectUriCtrl.text.trim();
    final name = _nameCtrl.text.trim();
    final rootPath = _cloudRootCtrl.text.trim();

    setState(() {
      _submitting = true;
      _error = null;
      _pkceSession = null;
    });

    try {
      final start = await widget.engine.startCloudOAuth(
        kind: _kind,
        name: name.isEmpty ? _kind.label : name,
        clientId: clientId,
        redirectUri: redirectUri,
        rootPath: rootPath.isEmpty ? null : rootPath,
      );

      final callback = await widget.oauthAuthenticator.authenticate(
        authorizeUrl: start.authorizeUrl,
        redirectUri: redirectUri,
      );

      await widget.engine.completeCloudOAuth(
        sessionId: start.sessionId,
        returnedState: callback.state ?? start.state,
        code: callback.code,
      );

      if (mounted) {
        Navigator.pop(context);
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e.toString();
          _pkceSession = null;
        });
      }
    } finally {
      if (mounted) {
        setState(() => _submitting = false);
      }
    }
  }

  Future<void> _submit() async {
    setState(() {
      _submitting = true;
      _error = null;
    });

    try {
      final name = _nameCtrl.text.trim();
      switch (_kind) {
        case SourceKind.local:
          await widget.engine.addLocalSource(name, _localPathCtrl.text.trim());
          if (mounted) Navigator.pop(context);
        case SourceKind.webdav:
          await widget.engine.addWebDavSource(
            name,
            _webdavUrlCtrl.text.trim(),
            username: _webdavUserCtrl.text.trim().isEmpty
                ? null
                : _webdavUserCtrl.text.trim(),
            password:
                _webdavPassCtrl.text.isEmpty ? null : _webdavPassCtrl.text,
          );
          if (mounted) Navigator.pop(context);
        case SourceKind.googleDrive:
        case SourceKind.oneDrive:
        case SourceKind.dropbox:
          if (_pkceSession == null) {
            final start = await widget.engine.startCloudOAuth(
              kind: _kind,
              name: name,
              clientId: _clientIdCtrl.text.trim(),
              redirectUri: _redirectUriCtrl.text.trim(),
              rootPath: _cloudRootCtrl.text.trim().isEmpty
                  ? null
                  : _cloudRootCtrl.text.trim(),
            );
            setState(() {
              _pkceSession = start;
              _returnedStateCtrl.text = start.state;
            });
          } else {
            var code = _authCodeCtrl.text.trim();
            var state = _returnedStateCtrl.text.trim();
            final callbackUri = Uri.tryParse(code);
            if (callbackUri != null &&
                callbackUri.queryParameters.containsKey('code')) {
              code = callbackUri.queryParameters['code'] ?? code;
              state = callbackUri.queryParameters['state'] ?? state;
            }
            await widget.engine.completeCloudOAuth(
              sessionId: _pkceSession!.sessionId,
              returnedState: state,
              code: code,
            );
            if (mounted) Navigator.pop(context);
          }
        case SourceKind.s3:
          await widget.engine.addS3Source(
            name: name,
            endpoint: _s3EndpointCtrl.text.trim(),
            region: _s3RegionCtrl.text.trim(),
            bucket: _s3BucketCtrl.text.trim(),
            prefix: _s3PrefixCtrl.text.trim().isEmpty
                ? null
                : _s3PrefixCtrl.text.trim(),
            accessKeyId: _s3AccessKeyCtrl.text.trim(),
            secretAccessKey: _s3SecretKeyCtrl.text,
            pathStyle: _s3PathStyle,
          );
          if (mounted) Navigator.pop(context);
        case SourceKind.youtube:
          await widget.engine.importYouTubePlaylist(
            _ytUrlCtrl.text.trim(),
            name: name.isEmpty ? null : name,
          );
          if (mounted) Navigator.pop(context);
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          _error = e.toString();
          if (_pkceSession != null) {
            _pkceSession = null;
          }
        });
      }
    } finally {
      if (mounted) {
        setState(() => _submitting = false);
      }
    }
  }
}

class _YouTubePlaybackModeCard extends StatelessWidget {
  const _YouTubePlaybackModeCard({required this.engine});

  final OpenMusicEngineClient engine;

  @override
  Widget build(BuildContext context) {
    final mode = engine.youtubePlaybackMode;
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: AppColors.surface,
        borderRadius: BorderRadius.circular(AppRadii.lg),
        border: Border.all(color: AppColors.borderSubtle),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Container(
            padding: const EdgeInsets.all(4),
            decoration: BoxDecoration(
              color: AppColors.surfaceElevated,
              borderRadius: BorderRadius.circular(AppRadii.pill),
              border: Border.all(color: AppColors.borderSubtle),
            ),
            child: Row(
              children: [
                _SegmentPill(
                  label: '本机 YouTube Music',
                  selected:
                      mode == YouTubePlaybackMode.handoffToYouTubeMusic,
                  onTap: () => engine.setYouTubePlaybackMode(
                    YouTubePlaybackMode.handoffToYouTubeMusic,
                  ),
                ),
                _SegmentPill(
                  label: 'App 内直连',
                  selected: mode == YouTubePlaybackMode.inAppDirect,
                  onTap: () => engine.setYouTubePlaybackMode(
                    YouTubePlaybackMode.inAppDirect,
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 10),
          Text(
            mode == YouTubePlaybackMode.handoffToYouTubeMusic
                ? '点击 YouTube 曲目或歌单时自动暂停本地音频，交由本机已登录 Premium 的 YouTube Music 播放（无广告且不报 403）。'
                : '尝试在 App 内直连播放 YouTube 音频流；YouTube 对受限视频会返回 HTTP 403 拦截。',
            style: const TextStyle(
              fontSize: 12,
              color: AppColors.textSecondary,
              height: 1.45,
            ),
          ),
        ],
      ),
    );
  }
}

class _SegmentPill extends StatelessWidget {
  const _SegmentPill({
    required this.label,
    required this.selected,
    required this.onTap,
  });

  final String label;
  final bool selected;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return Expanded(
      child: Material(
        color: selected ? AppColors.pillPrimaryBg : Colors.transparent,
        shape: const StadiumBorder(),
        child: InkWell(
          onTap: onTap,
          customBorder: const StadiumBorder(),
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 8, horizontal: 10),
            child: Text(
              label,
              textAlign: TextAlign.center,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: 12.5,
                fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                color: selected
                    ? AppColors.pillPrimaryFg
                    : AppColors.textSecondary,
              ),
            ),
          ),
        ),
      ),
    );
  }
}
