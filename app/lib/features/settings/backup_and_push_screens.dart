import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/android_bridge.dart';
import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../core/core_api.dart';

/// F149/F269: 24-word recovery key, encrypted server backup, and local file export.
class BackupRecoveryScreen extends StatefulWidget {
  const BackupRecoveryScreen({super.key});

  @override
  State<BackupRecoveryScreen> createState() => _BackupRecoveryScreenState();
}

class _BackupRecoveryScreenState extends State<BackupRecoveryScreen> {
  String? _words;
  bool _showKey = false;
  bool _busy = false;
  BackupInfo? _lastBackup;

  Future<void> _revealKey() async {
    final app = context.read<AppController>();
    final k = await app.core.recoveryKey();
    if (mounted) {
      setState(() {
        _words = k;
        _showKey = true;
      });
    }
  }

  Future<void> _backupNow() async {
    setState(() => _busy = true);
    try {
      final info = await context.read<AppController>().core.createBackup();
      if (!mounted) return;
      setState(() => _lastBackup = info);
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('Encrypted backup uploaded (${(info.size / 1024).ceil()} KB).')),
      );
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _exportFile() async {
    final loc = await getSaveLocation(suggestedName: 'm-s-ven-backup.msvbak');
    if (loc == null || !mounted) return;
    setState(() => _busy = true);
    try {
      final info = await context.read<AppController>().core.exportBackupFile(loc.path);
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(content: Text('Backup saved to ${loc.path} (${(info.size / 1024).ceil()} KB).')),
      );
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('Backups & recovery')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Text(
            'Backups are end-to-end encrypted with your 24-word recovery key. '
            'The server cannot read them, and losing the key makes backups unrecoverable.',
            style: t.textTheme.bodyMedium,
          ),
          const SizedBox(height: 16),
          Card(
            child: Padding(
              padding: const EdgeInsets.all(16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('Recovery key', style: t.textTheme.titleMedium),
                  const SizedBox(height: 8),
                  if (_showKey && _words != null) ...[
                    SelectableText(
                      _words!,
                      style: t.textTheme.bodyMedium?.copyWith(fontFamily: 'monospace'),
                    ),
                    const SizedBox(height: 8),
                    Row(
                      children: [
                        OutlinedButton.icon(
                          icon: const Icon(Icons.copy, size: 18),
                          label: const Text('Copy 24 words'),
                          onPressed: () {
                            Clipboard.setData(ClipboardData(text: _words!));
                            ScaffoldMessenger.of(context).showSnackBar(
                              const SnackBar(content: Text('Recovery key copied.')),
                            );
                          },
                        ),
                        const SizedBox(width: 8),
                        TextButton(
                          onPressed: () => setState(() => _showKey = false),
                          child: const Text('Hide'),
                        ),
                      ],
                    ),
                  ] else
                    FilledButton.tonalIcon(
                      icon: const Icon(Icons.key),
                      label: const Text('Show 24-word recovery key'),
                      onPressed: _revealKey,
                    ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 16),
          FilledButton.icon(
            icon: _busy
                ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                : const Icon(Icons.cloud_upload_outlined),
            label: const Text('Back up to server now'),
            onPressed: _busy ? null : _backupNow,
          ),
          const SizedBox(height: 8),
          OutlinedButton.icon(
            icon: const Icon(Icons.save_alt),
            label: const Text('Export backup file…'),
            onPressed: _busy ? null : _exportFile,
          ),
          if (_lastBackup != null) ...[
            const SizedBox(height: 12),
            Text(
              'Last backup: ${formatFull(_lastBackup!.createdAt)} (${(_lastBackup!.size / 1024).ceil()} KB)',
              style: t.textTheme.bodySmall,
            ),
          ],
        ],
      ),
    );
  }
}

/// F219/F227: Built-in UnifiedPush foreground connection vs external distributor.
class PushSettingsScreen extends StatefulWidget {
  const PushSettingsScreen({super.key});

  @override
  State<PushSettingsScreen> createState() => _PushSettingsScreenState();
}

class _PushSettingsScreenState extends State<PushSettingsScreen> {
  PushMode _mode = PushMode.builtIn;
  String _vapid = '';
  List<String> _distributors = const [];
  final _endpoint = TextEditingController();
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _loadDistributors();
  }

  @override
  void dispose() {
    _endpoint.dispose();
    super.dispose();
  }

  Future<void> _loadDistributors() async {
    final list = await AndroidBridge.instance.listDistributors();
    if (mounted) setState(() => _distributors = list);
  }

  Future<void> _apply(PushMode mode) async {
    setState(() => _busy = true);
    try {
      final app = context.read<AppController>();
      final info = await app.core.setPushConfig(PushConfig(mode: mode));
      if (mode == PushMode.builtIn) {
        await AndroidBridge.instance.startBuiltInPushService();
      } else {
        await AndroidBridge.instance.stopBuiltInPushService();
      }
      if (!mounted) return;
      setState(() {
        _mode = info.mode;
        _vapid = info.vapidPublicKey;
      });
      ScaffoldMessenger.of(context).showSnackBar(
        const SnackBar(content: Text('Background push mode updated.')),
      );
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('Background & UnifiedPush')),
      body: ListView(
        padding: const EdgeInsets.all(16),
        children: [
          Text(
            'm-s-ven does not use Firebase Cloud Messaging. On Android, keep the built-in '
            'background connection enabled (also works as a UnifiedPush distributor for other apps), '
            'or pick an external UnifiedPush distributor such as ntfy.',
            style: t.textTheme.bodyMedium,
          ),
          const SizedBox(height: 16),
          SegmentedButton<PushMode>(
            segments: const [
              ButtonSegment(value: PushMode.builtIn, label: Text('Built-in')),
              ButtonSegment(value: PushMode.external, label: Text('External')),
              ButtonSegment(value: PushMode.none, label: Text('Off')),
            ],
            selected: {_mode},
            onSelectionChanged: _busy ? null : (s) => _apply(s.first),
          ),
          if (_vapid.isNotEmpty) ...[
            const SizedBox(height: 16),
            ListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Server VAPID public key'),
              subtitle: SelectableText(_vapid, style: const TextStyle(fontFamily: 'monospace')),
            ),
          ],
          if (_distributors.isNotEmpty) ...[
            const SizedBox(height: 12),
            Text('Installed UnifiedPush distributors', style: t.textTheme.titleSmall),
            for (final pkg in _distributors)
              ListTile(
                title: Text(pkg),
                trailing: TextButton(
                  onPressed: () => AndroidBridge.instance.registerExternalDistributor(pkg),
                  child: const Text('Register'),
                ),
              ),
          ],
        ],
      ),
    );
  }
}

/// F149/F166: Restore an account from server backup or local file + 24-word recovery key.
class RestoreAccountScreen extends StatefulWidget {
  const RestoreAccountScreen({super.key});

  @override
  State<RestoreAccountScreen> createState() => _RestoreAccountScreenState();
}

class _RestoreAccountScreenState extends State<RestoreAccountScreen> {
  bool _fromFile = false;
  final _server = TextEditingController(text: 'wss://');
  final _email = TextEditingController();
  final _password = TextEditingController();
  final _recovery = TextEditingController();
  final _device = TextEditingController(text: Platform.isAndroid ? 'Android phone' : 'Desktop');
  String? _filePath;
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _server.dispose();
    _email.dispose();
    _password.dispose();
    _recovery.dispose();
    _device.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final app = context.read<AppController>();
      final kind = Platform.isAndroid ? DeviceKind.phone : DeviceKind.desktop;
      if (_fromFile) {
        if (_filePath == null) {
          setState(() => _error = 'Choose a backup file first.');
          return;
        }
        await app.restoreFromFile(
          path: _filePath!,
          recoveryKey: _recovery.text.trim(),
          deviceKind: kind,
          deviceName: _device.text.trim(),
        );
      } else {
        await app.restoreFromServer(
          serverUrl: _server.text.trim(),
          email: _email.text.trim(),
          password: _password.text,
          recoveryKey: _recovery.text.trim(),
          deviceKind: kind,
          deviceName: _device.text.trim(),
        );
      }
      if (mounted) Navigator.of(context).popUntil((r) => r.isFirst);
    } on CoreError catch (e) {
      if (mounted) setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Restore from backup')),
      body: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 480),
          child: ListView(
            padding: const EdgeInsets.all(20),
            children: [
              SegmentedButton<bool>(
                segments: const [
                  ButtonSegment(value: false, label: Text('From server')),
                  ButtonSegment(value: true, label: Text('From file')),
                ],
                selected: {_fromFile},
                onSelectionChanged: (s) => setState(() => _fromFile = s.first),
              ),
              const SizedBox(height: 16),
              if (!_fromFile) ...[
                TextField(
                  controller: _server,
                  decoration: const InputDecoration(labelText: 'Server URL (wss://…)'),
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: _email,
                  decoration: const InputDecoration(labelText: 'Email'),
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: _password,
                  obscureText: true,
                  decoration: const InputDecoration(labelText: 'Password'),
                ),
              ] else ...[
                OutlinedButton.icon(
                  icon: const Icon(Icons.folder_open),
                  label: Text(_filePath ?? 'Choose backup file…'),
                  onPressed: () async {
                    final f = await openFile();
                    if (f != null && mounted) setState(() => _filePath = f.path);
                  },
                ),
              ],
              const SizedBox(height: 12),
              TextField(
                controller: _recovery,
                maxLines: 3,
                decoration: const InputDecoration(labelText: '24-word recovery key'),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _device,
                decoration: const InputDecoration(labelText: 'This device name'),
              ),
              if (_error != null) ...[
                const SizedBox(height: 12),
                Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error)),
              ],
              const SizedBox(height: 20),
              FilledButton(
                onPressed: _busy ? null : _submit,
                child: Text(_busy ? 'Restoring…' : 'Restore account'),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// F166: Identity reset when all devices AND the recovery key are lost.
class ResetIdentityScreen extends StatefulWidget {
  const ResetIdentityScreen({super.key});

  @override
  State<ResetIdentityScreen> createState() => _ResetIdentityScreenState();
}

class _ResetIdentityScreenState extends State<ResetIdentityScreen> {
  final _server = TextEditingController(text: 'wss://');
  final _email = TextEditingController();
  final _password = TextEditingController();
  final _device = TextEditingController(text: Platform.isAndroid ? 'Android phone' : 'Desktop');
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _server.dispose();
    _email.dispose();
    _password.dispose();
    _device.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await context.read<AppController>().resetIdentity(
            serverUrl: _server.text.trim(),
            email: _email.text.trim(),
            password: _password.text,
            deviceKind: Platform.isAndroid ? DeviceKind.phone : DeviceKind.desktop,
            deviceName: _device.text.trim(),
          );
      if (mounted) Navigator.of(context).popUntil((r) => r.isFirst);
    } on CoreError catch (e) {
      if (mounted) setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('Reset lost identity')),
      body: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 480),
          child: ListView(
            padding: const EdgeInsets.all(20),
            children: [
              Text(
                'Use this only if you lost every device and your 24-word recovery key. '
                'It generates a brand new identity key; contacts will see a key-change warning '
                'and prior encrypted history cannot be recovered.',
                style: t.textTheme.bodyMedium?.copyWith(color: t.colorScheme.error),
              ),
              const SizedBox(height: 16),
              TextField(
                controller: _server,
                decoration: const InputDecoration(labelText: 'Server URL (wss://…)'),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _email,
                decoration: const InputDecoration(labelText: 'Email'),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _password,
                obscureText: true,
                decoration: const InputDecoration(labelText: 'Password'),
              ),
              const SizedBox(height: 12),
              TextField(
                controller: _device,
                decoration: const InputDecoration(labelText: 'This device name'),
              ),
              if (_error != null) ...[
                const SizedBox(height: 12),
                Text(_error!, style: TextStyle(color: t.colorScheme.error)),
              ],
              const SizedBox(height: 20),
              FilledButton(
                onPressed: _busy ? null : _submit,
                child: Text(_busy ? 'Resetting…' : 'Reset identity'),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

/// F137: Picks a target conversation when another Android app shares content into msv.
Future<void> showShareTargetPicker(BuildContext context, IncomingShare share) async {
  final app = context.read<AppController>();
  final convs = app.conversations;
  if (convs.isEmpty) return;
  final target = await showModalBottomSheet<ConversationView>(
    context: context,
    builder: (ctx) => SafeArea(
      child: ListView(
        shrinkWrap: true,
        children: [
          const ListTile(title: Text('Share to conversation…')),
          for (final c in convs)
            ListTile(
              title: Text(c.title),
              onTap: () => Navigator.of(ctx).pop(c),
            ),
        ],
      ),
    ),
  );
  if (target == null || !context.mounted) return;
  final chat = app.chat(target.id);
  if (share.text != null && share.text!.trim().isNotEmpty) {
    await chat.send(share.text!.trim());
  }
  for (final f in share.files) {
    final bytes = await File(f.path).readAsBytes();
    final kind = f.mime.startsWith('image/')
        ? AttachmentKind.image
        : f.mime.startsWith('audio/')
            ? AttachmentKind.voiceNote
            : f.mime.startsWith('video/')
                ? AttachmentKind.video
                : AttachmentKind.file;
    await chat.sendAttachment(SendAttachment(
      kind: kind,
      fileName: f.name,
      mimeType: f.mime,
      data: bytes,
    ));
  }
}
