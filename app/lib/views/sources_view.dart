import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:url_launcher/url_launcher.dart';

import '../models/music_models.dart';
import '../providers/app_providers.dart';
import '../services/engine_client.dart';
import '../services/oauth_bridge.dart';

class SourcesView extends ConsumerWidget {
  const SourcesView({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final engine = ref.watch(engineClientProvider);
    final isWide = MediaQuery.of(context).size.width >= 720;

    return ListenableBuilder(
      listenable: engine,
      builder: (context, _) {
        final activeScan = engine.activeScan;

        return Padding(
          padding: EdgeInsets.all(isWide ? 20 : 14),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Text(
                    '音源管理',
                    style: Theme.of(context).textTheme.headlineSmall?.copyWith(
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  FilledButton.icon(
                    onPressed: () => _showSourceWizard(context, engine),
                    icon: const Icon(Icons.add),
                    label: const Text('添加音源'),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  const Chip(label: Text('Local & WebDAV')),
                  const Chip(
                    label: Text('Cloud OAuth2 PKCE: Drive / OneDrive / Dropbox'),
                  ),
                  const Chip(label: Text('S3 Compatible')),
                  Chip(
                    label: Text(
                      engine.isYouTubeEnabled
                          ? 'YouTube Playlists: Enabled'
                          : 'YouTube Playlists: Disabled',
                    ),
                  ),
                ],
              ),
              if (engine.isYouTubeEnabled) ...[
                const SizedBox(height: 12),
                _YouTubePlaybackModeCard(engine: engine),
              ],
              if (activeScan != null) ...[
                const SizedBox(height: 12),
                _ScanProgressCard(progress: activeScan),
              ],
              const SizedBox(height: 14),
              Expanded(
                child: engine.sources.isEmpty
                    ? const Center(
                        child: Text('暂无音源 — 点击右上角“添加音源”打开配置向导'),
                      )
                    : ListView.builder(
                        itemCount: engine.sources.length,
                        itemBuilder: (context, index) {
                          final src = engine.sources[index];
                          return Card(
                            child: ListTile(
                              leading: Icon(_iconForKind(src.kind)),
                              title: Text(src.name),
                              subtitle: Text(
                                '${src.kind.label} · ${src.endpoint}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                              trailing: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  Text('${src.trackCount} 首'),
                                  const SizedBox(width: 8),
                                  if (src.kind != SourceKind.youtube)
                                    IconButton(
                                      tooltip: '扫描音源',
                                      icon: const Icon(Icons.refresh_rounded),
                                      onPressed: () async {
                                        try {
                                          await engine.scanSource(src.id);
                                        } catch (e) {
                                          if (context.mounted) {
                                            ScaffoldMessenger.of(
                                              context,
                                            ).showSnackBar(
                                              SnackBar(
                                                content: Text('扫描失败: $e'),
                                              ),
                                            );
                                          }
                                        }
                                      },
                                    ),
                                  IconButton(
                                    tooltip: '删除音源',
                                    icon: const Icon(
                                      Icons.delete_outline_rounded,
                                    ),
                                    onPressed: () => engine.deleteSource(src.id),
                                  ),
                                ],
                              ),
                            ),
                          );
                        },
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

  Future<void> _showSourceWizard(
    BuildContext context,
    OpenMusicEngineClient engine,
  ) async {
    await showDialog<void>(
      context: context,
      builder: (_) => SourceSetupWizardDialog(engine: engine),
    );
  }
}

class _ScanProgressCard extends StatelessWidget {
  const _ScanProgressCard({required this.progress});

  final ScanProgressModel progress;

  @override
  Widget build(BuildContext context) {
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(
                  progress.isDone
                      ? Icons.check_circle_outline_rounded
                      : Icons.sync_rounded,
                  size: 18,
                ),
                const SizedBox(width: 8),
                Text(
                  progress.isDone ? '扫描完成' : '正在增量扫描曲库...',
                  style: const TextStyle(fontWeight: FontWeight.w600),
                ),
                const Spacer(),
                Text(
                  '已扫 ${progress.scannedFiles} · 更新 ${progress.updatedTracks} · 跳过 ${progress.skippedFiles} · 失败 ${progress.failedFiles}',
                  style: Theme.of(context).textTheme.bodySmall,
                ),
              ],
            ),
            const SizedBox(height: 8),
            LinearProgressIndicator(value: progress.isDone ? 1.0 : null),
            if (progress.currentPath != null) ...[
              const SizedBox(height: 4),
              Text(
                progress.currentPath!,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: Theme.of(context).textTheme.labelSmall,
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class SourceSetupWizardDialog extends StatefulWidget {
  const SourceSetupWizardDialog({
    super.key,
    required this.engine,
    this.oauthAuthenticator = const DefaultOAuthAuthenticator(),
    this.isIOSOverride,
  });

  final OpenMusicEngineClient engine;
  final OAuthAuthenticator oauthAuthenticator;
  final bool? isIOSOverride;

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
    return AlertDialog(
      title: const Text('音源配置向导'),
      content: SizedBox(
        width: 480,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              DropdownButtonFormField<SourceKind>(
                initialValue: _kind,
                decoration: const InputDecoration(
                  labelText: '音源类型',
                  border: OutlineInputBorder(),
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
                  border: OutlineInputBorder(),
                ),
              ),
              const SizedBox(height: 12),
              ..._buildFieldsForKind(),
              if (_error != null) ...[
                const SizedBox(height: 12),
                Text(
                  _error!,
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ],
            ],
          ),
        ),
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
            decoration: const InputDecoration(
              labelText: '本地文件夹路径',
              border: OutlineInputBorder(),
            ),
          ),
        ];
      case SourceKind.webdav:
        return [
          TextField(
            controller: _webdavUrlCtrl,
            decoration: const InputDecoration(
              labelText: 'WebDAV 地址',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _webdavUserCtrl,
            decoration: const InputDecoration(
              labelText: '用户名 (可选)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _webdavPassCtrl,
            obscureText: true,
            decoration: const InputDecoration(
              labelText: '密码 (可选)',
              border: OutlineInputBorder(),
            ),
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
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _redirectUriCtrl,
            onChanged: (_) => _redirectEditedManually = true,
            decoration: InputDecoration(
              labelText: 'Redirect URI',
              helperText: _isIOS && _kind == SourceKind.googleDrive
                  ? '填入 iOS Client ID 后会自动生成 Google 回调地址'
                  : null,
              border: const OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _cloudRootCtrl,
            decoration: const InputDecoration(
              labelText: '根路径 / Folder ID (可选)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 12),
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
              padding: const EdgeInsets.all(10),
              decoration: BoxDecoration(
                color: Theme.of(context).colorScheme.surfaceContainerHighest,
                borderRadius: BorderRadius.circular(8),
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    '1. 在浏览器完成授权，然后粘贴回调 Authorization Code：',
                    style: TextStyle(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 6),
                  Row(
                    children: [
                      OutlinedButton.icon(
                        onPressed: () {
                          final uri = Uri.tryParse(_pkceSession!.authorizeUrl);
                          if (uri != null) {
                            launchUrl(uri, mode: LaunchMode.externalApplication);
                          }
                        },
                        icon: const Icon(Icons.open_in_new, size: 16),
                        label: const Text('打开授权页'),
                      ),
                      const SizedBox(width: 8),
                      TextButton.icon(
                        onPressed: () {
                          Clipboard.setData(
                            ClipboardData(text: _pkceSession!.authorizeUrl),
                          );
                        },
                        icon: const Icon(Icons.copy, size: 16),
                        label: const Text('复制链接'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _authCodeCtrl,
              decoration: const InputDecoration(
                labelText: 'Authorization Code (或完整回调 URL)',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _returnedStateCtrl,
              decoration: const InputDecoration(
                labelText: 'State (自动匹配当前会话)',
                border: OutlineInputBorder(),
              ),
            ),
          ],
        ];
      case SourceKind.s3:
        return [
          TextField(
            controller: _s3EndpointCtrl,
            decoration: const InputDecoration(
              labelText: 'S3 Endpoint',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _s3RegionCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Region',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  controller: _s3BucketCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Bucket',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _s3PrefixCtrl,
            decoration: const InputDecoration(
              labelText: 'Prefix (可选)',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _s3AccessKeyCtrl,
            decoration: const InputDecoration(
              labelText: 'Access Key ID',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _s3SecretKeyCtrl,
            obscureText: true,
            decoration: const InputDecoration(
              labelText: 'Secret Access Key (仅存安全凭据库)',
              border: OutlineInputBorder(),
            ),
          ),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Path-Style URL (MinIO / R2 / 兼容对象存储)'),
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
              border: OutlineInputBorder(),
            ),
          ),
          if (!widget.engine.isYouTubeEnabled) ...[
            const SizedBox(height: 8),
            const Text(
              '当前构建未启用 youtube-source Feature。',
              style: TextStyle(color: Colors.amber),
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
            password: _webdavPassCtrl.text.isEmpty ? null : _webdavPassCtrl.text,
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
    return Card(
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 12,
              runSpacing: 8,
              children: [
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const Icon(Icons.smart_display_rounded, size: 20),
                    const SizedBox(width: 8),
                    Text(
                      'YouTube 播放方式',
                      style: Theme.of(context).textTheme.titleSmall?.copyWith(
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ],
                ),
                SegmentedButton<YouTubePlaybackMode>(
                  segments: const [
                    ButtonSegment(
                      value: YouTubePlaybackMode.handoffToYouTubeMusic,
                      icon: Icon(Icons.open_in_new_rounded, size: 16),
                      label: Text('本机 YouTube Music'),
                    ),
                    ButtonSegment(
                      value: YouTubePlaybackMode.inAppDirect,
                      icon: Icon(Icons.audiotrack_rounded, size: 16),
                      label: Text('App 内直连'),
                    ),
                  ],
                  selected: {mode},
                  onSelectionChanged: (selection) {
                    if (selection.isNotEmpty) {
                      engine.setYouTubePlaybackMode(selection.first);
                    }
                  },
                ),
              ],
            ),
            const SizedBox(height: 6),
            Text(
              mode == YouTubePlaybackMode.handoffToYouTubeMusic
                  ? '点击 YouTube 曲目或歌单时自动暂停本地音频，交由本机已登录 Premium 的 YouTube Music 播放（无广告且不报 403）。'
                  : '尝试在 App 内直连播放 YouTube 音频流；YouTube 对受限视频会返回 HTTP 403 拦截。',
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ],
        ),
      ),
    );
  }
}
