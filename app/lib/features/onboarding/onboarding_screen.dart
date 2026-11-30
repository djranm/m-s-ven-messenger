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

DeviceKind get _thisDeviceKind =>
    defaultTargetPlatform == TargetPlatform.android ? DeviceKind.phone : DeviceKind.desktop;

String get _defaultDeviceName => switch (defaultTargetPlatform) {
      TargetPlatform.android => 'Android phone',
      TargetPlatform.windows => 'Windows PC',
      TargetPlatform.macOS => 'Mac',
      TargetPlatform.linux => 'Linux desktop',
      _ => 'This device',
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
                        Text('m-s-ven',
                            style: t.textTheme.headlineMedium
                                ?.copyWith(color: MsvPalette.of(context).onHeader)),
                        const SizedBox(height: 4),
                        const Text('Your buddy list, end-to-end encrypted.',
                            textAlign: TextAlign.center),
                      ]),
                    ),
                  ),
                  const SizedBox(height: 32),
                  FilledButton.icon(
                    icon: const Icon(Icons.person_add),
                    label: const Text('Create an account'),
                    onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute(builder: (_) => const RegisterScreen())),
                  ),
                  const SizedBox(height: 12),
                  OutlinedButton.icon(
                    icon: const Icon(Icons.qr_code_2),
                    label: const Text('Link this device to my account'),
                    onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute(builder: (_) => const LinkThisDeviceScreen())),
                  ),
                  const SizedBox(height: 16),
                  Text(
                    'Registration is by invite. Ask whoever runs your server for an '
                    'invite code or link.',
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
  final _device = TextEditingController(text: _defaultDeviceName);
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
      appBar: AppBar(title: const Text('Create an account')),
      body: Constrained(
        maxWidth: 480,
        child: Form(
          key: _form,
          child: ListView(
            padding: const EdgeInsets.all(16),
            children: [
              TextFormField(
                controller: _invite,
                decoration: const InputDecoration(
                  labelText: 'Invite code or link',
                  helperText: 'Pasting an msv://invite link fills in the server too',
                  prefixIcon: Icon(Icons.confirmation_number_outlined),
                ),
                onChanged: _maybeExpandInvite,
                validator: (v) => (v == null || v.trim().isEmpty) ? 'Required' : null,
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _server,
                keyboardType: TextInputType.url,
                decoration: const InputDecoration(
                  labelText: 'Server',
                  hintText: 'wss://chat.example.org/v1/stream',
                  prefixIcon: Icon(Icons.dns_outlined),
                ),
                validator: (v) {
                  final s = v?.trim() ?? '';
                  if (!s.startsWith('wss://') || s.length <= 6) {
                    return 'Use a wss:// address';
                  }
                  return null;
                },
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _email,
                keyboardType: TextInputType.emailAddress,
                autofillHints: const [AutofillHints.email],
                decoration: const InputDecoration(
                  labelText: 'Email',
                  prefixIcon: Icon(Icons.alternate_email),
                ),
                validator: (v) => (v == null || !v.contains('@')) ? 'Enter your email' : null,
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _password,
                obscureText: !_showPassword,
                autofillHints: const [AutofillHints.newPassword],
                decoration: InputDecoration(
                  labelText: 'Password',
                  prefixIcon: const Icon(Icons.lock_outline),
                  suffixIcon: IconButton(
                    tooltip: _showPassword ? 'Hide password' : 'Show password',
                    icon: Icon(_showPassword ? Icons.visibility_off : Icons.visibility),
                    onPressed: () => setState(() => _showPassword = !_showPassword),
                  ),
                ),
                validator: (v) =>
                    (v == null || v.length < 8) ? 'At least 8 characters' : null,
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _device,
                decoration: const InputDecoration(
                  labelText: 'Name for this device',
                  prefixIcon: Icon(Icons.devices),
                ),
                validator: (v) => (v == null || v.trim().isEmpty) ? 'Required' : null,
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
                    : const Text('Create account'),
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
      setState(() => _error = 'Enter your server address first');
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
      setState(() => _error = 'Enter your server address first');
      return;
    }
    final core = context.read<AppController>().core;
    final code = await scanOrPasteCode(context,
        title: 'Code from your other device',
        hint: 'On a device that is already signed in, open Devices → Link a new device → '
            'Show a code, then copy the code and paste it here.');
    if (code == null || !mounted) return;
    setState(() {
      _working = true;
      _error = null;
    });
    try {
      await core.linkNewScan(_server.text.trim(), code);
      setState(() => _stage = 'Waiting for your other device…');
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
      appBar: AppBar(title: const Text('Link this device')),
      body: Constrained(
        maxWidth: 480,
        child: ListView(
          padding: const EdgeInsets.all(16),
          children: [
            const Text(
              'Every device is equal. Link this one from a device that is already '
              'signed in: open Devices → Link a new device there.',
            ),
            const SizedBox(height: 16),
            TextField(
              controller: _server,
              keyboardType: TextInputType.url,
              decoration: const InputDecoration(
                labelText: 'Server',
                hintText: 'wss://chat.example.org/v1/stream',
                prefixIcon: Icon(Icons.dns_outlined),
              ),
              onChanged: (_) => setState(() {}),
            ),
            const SizedBox(height: 24),
            if (_qr == null) ...[
              FilledButton.icon(
                icon: const Icon(Icons.qr_code_2),
                label: const Text('Show a QR code to scan'),
                onPressed: _working ? null : _showQr,
              ),
              const SizedBox(height: 12),
              OutlinedButton.icon(
                icon: Icon(canScanQr ? Icons.qr_code_scanner : Icons.content_paste),
                label: Text(canScanQr
                    ? "Scan the other device's code"
                    : "Paste the other device's code"),
                onPressed: _working ? null : _scan,
              ),
            ] else
              Center(
                child: QrWithCopy(
                  data: _qr!,
                  caption: 'Scan this with your signed-in device\n'
                      '(or copy the code and paste it there)',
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
