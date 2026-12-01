// Blocking screen for a device that was removed from the account
// (Event::DeviceRevoked, or connect() failing with DEVICE_REVOKED).
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../core/core_api.dart';

class DeviceRevokedScreen extends StatefulWidget {
  const DeviceRevokedScreen({super.key});

  @override
  State<DeviceRevokedScreen> createState() => _DeviceRevokedScreenState();
}

class _DeviceRevokedScreenState extends State<DeviceRevokedScreen> {
  bool _busy = false;
  String? _error;

  Future<void> _wipe() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await context.read<AppController>().wipeLocalData();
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
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(24),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 420),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Icon(Icons.phonelink_erase, size: 64, color: t.colorScheme.error),
                  const SizedBox(height: 16),
                  Text('This device was removed from your account',
                      textAlign: TextAlign.center, style: t.textTheme.headlineSmall),
                  const SizedBox(height: 12),
                  const Text(
                    'One of your other devices removed this one, so it can no longer '
                    'send or receive messages. The messages, contacts and keys stored '
                    'here can\'t be used any more.',
                    textAlign: TextAlign.center,
                  ),
                  const SizedBox(height: 8),
                  const Text(
                    'Remove the local data to start over: then you can link this device '
                    'to your account again or create a new account. Your other devices '
                    'are not affected.',
                    textAlign: TextAlign.center,
                  ),
                  const SizedBox(height: 24),
                  if (_error != null)
                    Padding(
                      padding: const EdgeInsets.only(bottom: 12),
                      child: Text(_error!,
                          textAlign: TextAlign.center,
                          style: TextStyle(color: t.colorScheme.error)),
                    ),
                  FilledButton.icon(
                    style: FilledButton.styleFrom(
                      backgroundColor: t.colorScheme.error,
                      foregroundColor: t.colorScheme.onError,
                    ),
                    onPressed: _busy ? null : _wipe,
                    icon: _busy
                        ? const SizedBox.square(
                            dimension: 18, child: CircularProgressIndicator(strokeWidth: 2))
                        : const Icon(Icons.delete_forever),
                    label: const Text('Remove local data'),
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

/// Shows [DeviceRevokedScreen] instead of the whole app (all routes) while
/// [AppPhase.revoked]; the app's navigator is rebuilt from scratch afterwards.
class RevokedGate extends StatelessWidget {
  const RevokedGate({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) {
    final revoked = context.select<AppController, bool>((a) => a.phase == AppPhase.revoked);
    if (!revoked) return child;
    // Its own navigator gives the screen an Overlay (tooltips, menus).
    return Navigator(
      onGenerateRoute: (_) => MaterialPageRoute<void>(builder: (_) => const DeviceRevokedScreen()),
    );
  }
}
