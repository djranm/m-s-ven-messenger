// First run: create an account with an invite, or link this device to an
// existing account by QR.
import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/theme.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../devices/qr_scan.dart';
import '../settings/backup_and_push_screens.dart';
import '../../l10n/l10n.dart';

DeviceKind get _thisDeviceKind =>
    defaultTargetPlatform == TargetPlatform.android ? DeviceKind.phone : DeviceKind.desktop;

String _defaultDeviceName(AppLocalizations l) => switch (defaultTargetPlatform) {
      TargetPlatform.android => l.deviceNameAndroid,
      TargetPlatform.windows => l.deviceNameWindows,
      TargetPlatform.macOS => l.deviceNameMac,
      TargetPlatform.linux => l.deviceNameLinux,
      _ => l.deviceNameOther,
    };

/// Parses `msv://invite?s=<host>&c=<code>&k=…` into (server URL, code).
(String, String)? parseInviteLink(String text) {
  final u = Uri.tryParse(text.trim());
  if (u == null || u.scheme != 'msv' || u.host != 'invite') return null;
  final host = u.queryParameters['s'], code = u.queryParameters['c'];
  if (host == null || code == null) return null;
  return ('wss://$host/v1/stream', code);
}

class OnboardingScreen extends StatelessWidget {
  const OnboardingScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(24),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 420),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  ClipRRect(
                    borderRadius: BorderRadius.circular(16),
                    child: SkinHeader(
                      padding: const EdgeInsets.all(24),
                      child: Column(children: [
                        const Icon(Icons.people_alt_rounded, size: 56),
                        const SizedBox(height: 8),
                        Text(context.l10n.appName,
                            style: t.textTheme.headlineMedium
                                ?.copyWith(color: MsvPalette.of(context).onHeader)),
                        const SizedBox(height: 4),
                        Text(context.l10n.tagline,
                            textAlign: TextAlign.center),
                      ]),
                    ),
                  ),
                  const SizedBox(height: 32),
                  FilledButton.icon(
                    icon: const Icon(Icons.person_add),
                    label: Text(context.l10n.createAnAccount),
                    onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute(builder: (_) => const RegisterScreen())),
                  ),
                  const SizedBox(height: 12),
                  OutlinedButton.icon(
                    icon: const Icon(Icons.qr_code_2),
                    label: Text(context.l10n.linkThisDeviceToAccount),
                    onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute(builder: (_) => const LinkThisDeviceScreen())),
                  ),
                  const SizedBox(height: 8),
                  TextButton.icon(
                    icon: const Icon(Icons.restore),
                    label: const Text('Restore from backup'),
                    onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute(builder: (_) => const RestoreAccountScreen())),
                  ),
                  TextButton(
                    onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute(builder: (_) => const ResetIdentityScreen())),
                    child: const Text('Lost all devices & recovery key? Reset identity'),
                  ),
                  const SizedBox(height: 16),
                  Text(
                    context.l10n.registrationByInvite,
                    textAlign: TextAlign.center,
                    style: t.textTheme.bodySmall,
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class RegisterScreen extends StatefulWidget {
  const RegisterScreen({super.key});

  @override
  State<RegisterScreen> createState() => _RegisterScreenState();
}

class _RegisterScreenState extends State<RegisterScreen> {
  final _form = GlobalKey<FormState>();
  final _server = TextEditingController(text: 'wss://');
  final _invite = TextEditingController();
  final _email = TextEditingController();
  final _password = TextEditingController();
  final _device = TextEditingController(text: _defaultDeviceName(platformL10n()));
  bool _busy = false;
  bool _showPassword = false;
  String? _error;

  @override
  void dispose() {
    for (final c in [_server, _invite, _email, _password, _device]) {
      c.dispose();
    }
    super.dispose();
  }

  void _maybeExpandInvite(String v) {
    final parsed = parseInviteLink(v);
    if (parsed != null) {
      _server.text = parsed.$1;
      _invite.text = parsed.$2;
    }
  }

  Future<void> _submit() async {
    if (!_form.currentState!.validate()) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await context.read<AppController>().register(
            serverUrl: _server.text.trim(),
            inviteCode: _invite.text.trim(),
            email: _email.text.trim(),
            password: _password.text,
            deviceKind: _thisDeviceKind,
            deviceName: _device.text.trim(),
          );
      if (mounted) Navigator.of(context).popUntil((r) => r.isFirst);
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: Text(context.l10n.createAnAccount)),
      body: Constrained(
        maxWidth: 480,
        child: Form(
          key: _form,
          child: ListView(
            padding: const EdgeInsets.all(16),
            children: [
              TextFormField(
                controller: _invite,
                decoration: InputDecoration(
                  labelText: context.l10n.inviteCodeOrLink,
                  helperText: context.l10n.inviteCodeHelper,
                  prefixIcon: const Icon(Icons.confirmation_number_outlined),
                ),
                onChanged: _maybeExpandInvite,
                validator: (v) => (v == null || v.trim().isEmpty) ? context.l10n.required : null,
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _server,
                keyboardType: TextInputType.url,
                decoration: InputDecoration(
                  labelText: context.l10n.server,
                  hintText: 'wss://chat.example.org/v1/stream',
                  prefixIcon: const Icon(Icons.dns_outlined),
                ),
                validator: (v) {
                  final s = v?.trim() ?? '';
                  if (!s.startsWith('wss://') || s.length <= 6) {
                    return context.l10n.useWssAddress;
                  }
                  return null;
                },
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _email,
                keyboardType: TextInputType.emailAddress,
                autofillHints: const [AutofillHints.email],
                decoration: InputDecoration(
                  labelText: context.l10n.email,
                  prefixIcon: const Icon(Icons.alternate_email),
                ),
                validator: (v) => (v == null || !v.contains('@')) ? context.l10n.enterYourEmail : null,
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _password,
                obscureText: !_showPassword,
                autofillHints: const [AutofillHints.newPassword],
                decoration: InputDecoration(
                  labelText: context.l10n.password,
                  prefixIcon: const Icon(Icons.lock_outline),
                  suffixIcon: IconButton(
                    tooltip: _showPassword ? context.l10n.hidePassword : context.l10n.showPassword,
                    icon: Icon(_showPassword ? Icons.visibility_off : Icons.visibility),
                    onPressed: () => setState(() => _showPassword = !_showPassword),
                  ),
                ),
                validator: (v) =>
                    (v == null || v.length < 8) ? context.l10n.atLeast8Chars : null,
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _device,
                decoration: InputDecoration(
                  labelText: context.l10n.deviceNameLabel,
                  prefixIcon: const Icon(Icons.devices),
                ),
                validator: (v) => (v == null || v.trim().isEmpty) ? context.l10n.required : null,
              ),
              if (_error != null) ...[
                const SizedBox(height: 12),
                Text(_error!, style: TextStyle(color: Theme.of(context).colorScheme.error)),
              ],
              const SizedBox(height: 24),
              FilledButton(
                onPressed: _busy ? null : _submit,
                child: _busy
                    ? const SizedBox.square(
                        dimension: 20, child: CircularProgressIndicator(strokeWidth: 2))
                    : Text(context.l10n.createAccount),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class LinkThisDeviceScreen extends StatefulWidget {
  const LinkThisDeviceScreen({super.key});

  @override
  State<LinkThisDeviceScreen> createState() => _LinkThisDeviceScreenState();
}

class _LinkThisDeviceScreenState extends State<LinkThisDeviceScreen> {
  final _server = TextEditingController(text: 'wss://');
  String? _qr;
  String? _stage;
  String? _error;
  bool _working = false;
  StreamSubscription<LinkProgress>? _sub;

  @override
  void initState() {
    super.initState();
    final app = context.read<AppController>();
    _sub = app.linkProgress.listen((p) async {
      if (!mounted) return;
      setState(() {
        _stage = p.stage;
        _error = p.error;
      });
      if (p.done && p.error == null) {
        await app.onLinked();
        if (mounted) Navigator.of(context).popUntil((r) => r.isFirst);
      }
    });
  }

  @override
  void dispose() {
    _sub?.cancel();
    _server.dispose();
    super.dispose();
  }

  bool get _serverOk => _server.text.trim().startsWith('wss://') && _server.text.trim().length > 6;

  Future<void> _showQr() async {
    if (!_serverOk) {
      setState(() => _error = context.l10n.enterServerFirst);
      return;
    }
    setState(() {
      _working = true;
      _error = null;
    });
    try {
      final s = await context.read<AppController>().core.linkNewDeviceShowQr(_server.text.trim());
      setState(() => _qr = s.qr);
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _working = false);
    }
  }

  Future<void> _scan() async {
    if (!_serverOk) {
      setState(() => _error = context.l10n.enterServerFirst);
      return;
    }
    final core = context.read<AppController>().core;
    final code = await scanOrPasteCode(context,
        title: context.l10n.codeFromOtherDevice,
        hint: context.l10n.codeFromOtherDeviceHint);
    if (code == null || !mounted) return;
    setState(() {
      _working = true;
      _error = null;
    });
    try {
      await core.linkNewScan(_server.text.trim(), code);
      setState(() => _stage = context.l10n.waitingForOtherDevice);
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _working = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: Text(context.l10n.linkThisDevice)),
      body: Constrained(
        maxWidth: 480,
        child: ListView(
          padding: const EdgeInsets.all(16),
          children: [
            Text(context.l10n.linkThisDeviceIntro),
            const SizedBox(height: 16),
            TextField(
              controller: _server,
              keyboardType: TextInputType.url,
              decoration: InputDecoration(
                labelText: context.l10n.server,
                hintText: 'wss://chat.example.org/v1/stream',
                prefixIcon: const Icon(Icons.dns_outlined),
              ),
              onChanged: (_) => setState(() {}),
            ),
            const SizedBox(height: 24),
            if (_qr == null) ...[
              FilledButton.icon(
                icon: const Icon(Icons.qr_code_2),
                label: Text(context.l10n.showQrToScan),
                onPressed: _working ? null : _showQr,
              ),
              const SizedBox(height: 12),
              OutlinedButton.icon(
                icon: Icon(canScanQr ? Icons.qr_code_scanner : Icons.content_paste),
                label: Text(canScanQr
                    ? context.l10n.scanOtherDeviceCode
                    : context.l10n.pasteOtherDeviceCode),
                onPressed: _working ? null : _scan,
              ),
            ] else
              Center(
                child: QrWithCopy(
                  data: _qr!,
                  caption: context.l10n.scanThisWithSignedInDevice,
                ),
              ),
            if (_stage != null) ...[
              const SizedBox(height: 24),
              Row(children: [
                const SizedBox.square(
                    dimension: 18, child: CircularProgressIndicator(strokeWidth: 2)),
                const SizedBox(width: 12),
                Expanded(child: Text(_stage!)),
              ]),
            ],
            if (_error != null) ...[
              const SizedBox(height: 16),
              Text(_error!, style: TextStyle(color: t.colorScheme.error)),
            ],
          ],
        ),
      ),
    );
  }
}
