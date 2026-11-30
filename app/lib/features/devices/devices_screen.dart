// Linked devices: list, revoke, link a new one (show QR / scan or paste).
import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import 'qr_scan.dart';

const maxDevices = 5;

class DevicesScreen extends StatefulWidget {
  const DevicesScreen({super.key});

  @override
  State<DevicesScreen> createState() => _DevicesScreenState();
}

class _DevicesScreenState extends State<DevicesScreen> {
  late final AppController app = context.read<AppController>();
  List<DeviceView>? _devices;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    final d = await app.core.devices();
    if (mounted) setState(() => _devices = d);
  }

  Future<void> _revoke(DeviceView d) async {
    if (!await confirm(context,
        title: 'Remove ${d.name}?',
        body: 'It is signed out, removed from all your chats and can no longer read new '
            'messages.',
        action: 'Remove',
        destructive: true)) {
      return;
    }
    if (!mounted) return;
    await guard(context, () => app.core.revokeDevice(d.deviceId), success: '${d.name} removed');
    await _load();
  }

  @override
  Widget build(BuildContext context) {
    final devices = _devices;
    return Scaffold(
      appBar: AppBar(title: const Text('Devices')),
      body: Constrained(
        child: devices == null
            ? const Center(child: CircularProgressIndicator())
            : ListView(
                children: [
                  const Padding(
                    padding: EdgeInsets.all(16),
                    child: Text('Every device is equal: each one has its own keys and can '
                        'link or remove the others. You can have up to $maxDevices.'),
                  ),
                  for (final d in devices)
                    ListTile(
                      leading: Icon(deviceIcon(d.kind)),
                      title: Text(d.current ? '${d.name} (this device)' : d.name),
                      subtitle: Text([
                        'Linked ${formatListTime(d.linkedAt)}',
                        if (d.lastActiveAt != null && !d.current)
                          'last active ${formatListTime(d.lastActiveAt!)}',
                      ].join(' · ')),
                      trailing: d.current
                          ? null
                          : IconButton(
                              tooltip: 'Remove ${d.name}',
                              icon: const Icon(Icons.link_off),
                              onPressed: () => _revoke(d),
                            ),
                    ),
                  Padding(
                    padding: const EdgeInsets.all(16),
                    child: FilledButton.icon(
                      icon: const Icon(Icons.add_link),
                      label: const Text('Link a new device'),
                      onPressed: devices.length >= maxDevices
                          ? null
                          : () async {
                              await AppNav.push(context, const LinkNewDeviceScreen(),
                                  name: '/devices/link');
                              await _load();
                            },
                    ),
                  ),
                ],
              ),
      ),
    );
  }
}

/// On an existing device: link a new one.
class LinkNewDeviceScreen extends StatefulWidget {
  const LinkNewDeviceScreen({super.key});

  @override
  State<LinkNewDeviceScreen> createState() => _LinkNewDeviceScreenState();
}

class _LinkNewDeviceScreenState extends State<LinkNewDeviceScreen> {
  late final AppController app = context.read<AppController>();
  StreamSubscription<LinkProgress>? _sub;
  String? _qr;
  String? _stage;
  String? _error;
  bool _done = false;

  @override
  void initState() {
    super.initState();
    _sub = app.linkProgress.listen((p) {
      if (!mounted) return;
      setState(() {
        _stage = p.stage;
        _error = p.error;
        _done = p.done && p.error == null;
      });
    });
  }

  @override
  void dispose() {
    _sub?.cancel();
    super.dispose();
  }

  Future<void> _scan() async {
    final code = await scanOrPasteCode(context,
        title: "New device's code",
        hint: 'On the new device choose "Link this device", show its QR code and '
            'copy the code, then paste it here.');
    if (code == null || !mounted) return;
    setState(() => _error = null);
    try {
      await app.core.linkExistingScan(code);
      setState(() => _stage = 'Connecting…');
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    }
  }

  Future<void> _show() async {
    try {
      final s = await app.core.linkExistingShowQr();
      setState(() => _qr = s.qr);
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('Link a new device')),
      body: Constrained(
        maxWidth: 480,
        child: ListView(
          padding: const EdgeInsets.all(16),
          children: [
            if (_done) ...[
              Icon(Icons.check_circle, size: 64, color: t.colorScheme.primary),
              const SizedBox(height: 12),
              const Text('Device linked. It will catch up on your contacts and chats.',
                  textAlign: TextAlign.center),
              const SizedBox(height: 16),
              FilledButton(onPressed: () => Navigator.pop(context), child: const Text('Done')),
            ] else ...[
              const Text('On the new device, install m-s-ven and choose '
                  '"Link this device to my account". Then either:'),
              const SizedBox(height: 16),
              if (_qr == null) ...[
                FilledButton.icon(
                  icon: Icon(canScanQr ? Icons.qr_code_scanner : Icons.content_paste),
                  label: Text(canScanQr ? 'Scan the code on the new device' : "Paste the new device's code"),
                  onPressed: _scan,
                ),
                const SizedBox(height: 12),
                OutlinedButton.icon(
                  icon: const Icon(Icons.qr_code_2),
                  label: const Text('Show a code for the new device to scan'),
                  onPressed: _show,
                ),
              ] else
                Center(
                  child: QrWithCopy(
                    data: _qr!,
                    caption: 'Scan this with the new device\n(or copy the code and paste it there)',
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
              const SizedBox(height: 24),
              Text(
                'Only link devices you own. A linked device can read all new messages '
                'and act as you.',
                style: t.textTheme.bodySmall,
              ),
            ],
          ],
        ),
      ),
    );
  }
}
