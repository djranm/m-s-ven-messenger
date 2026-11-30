// Add a contact by email or invite link; create an invite link to share.
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../core/core_api.dart';
import '../devices/qr_scan.dart';

Future<void> showAddContact(BuildContext context) => showDialog<void>(
      context: context,
      builder: (_) => const AddContactDialog(),
    );

class AddContactDialog extends StatefulWidget {
  const AddContactDialog({super.key});

  @override
  State<AddContactDialog> createState() => _AddContactDialogState();
}

class _AddContactDialogState extends State<AddContactDialog> {
  final _input = TextEditingController();
  String? _error;
  bool _busy = false;

  @override
  void dispose() {
    _input.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    final v = _input.text.trim();
    if (v.isEmpty) return;
    final app = context.read<AppController>();
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      if (v.startsWith('msv://')) {
        await app.core.redeemInvite(v);
      } else {
        await app.core.requestContact(v);
      }
      await app.refreshContacts();
      if (!mounted) return;
      Navigator.pop(context);
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(
        content: Text(v.startsWith('msv://')
            ? 'Invite accepted'
            : 'Request sent. They need to accept before you can chat.'),
      ));
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _scan() async {
    final code = await scanOrPasteCode(context,
        title: 'Invite link', hint: 'Paste an msv://invite link you were sent.');
    if (code != null) {
      _input.text = code;
      await _submit();
    }
  }

  Future<void> _createInvite() async {
    final app = context.read<AppController>();
    try {
      final link = await app.core.createInvite();
      if (!mounted) return;
      Navigator.pop(context);
      await showInviteLink(context, link);
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    }
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Add a contact'),
      content: SizedBox(
        width: 400,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            const Text('Enter their email address, or paste an invite link they sent you.'),
            const SizedBox(height: 12),
            TextField(
              key: const ValueKey('add-contact-field'),
              controller: _input,
              autofocus: true,
              keyboardType: TextInputType.emailAddress,
              decoration: InputDecoration(
                labelText: 'Email or invite link',
                errorText: _error,
                suffixIcon: IconButton(
                  tooltip: canScanQr ? 'Scan invite QR' : 'Paste invite link',
                  icon: Icon(canScanQr ? Icons.qr_code_scanner : Icons.content_paste),
                  onPressed: _scan,
                ),
              ),
              onSubmitted: (_) => _submit(),
            ),
            const SizedBox(height: 16),
            TextButton.icon(
              icon: const Icon(Icons.link),
              label: const Text('Invite someone new instead'),
              onPressed: _createInvite,
            ),
          ],
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(
          onPressed: _busy ? null : _submit,
          child: const Text('Add'),
        ),
      ],
    );
  }
}

/// Shows an invite link with QR and copy button.
Future<void> showInviteLink(BuildContext context, InviteLink link) => showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Invite link'),
        content: SizedBox(
          width: 360,
          child: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                QrWithCopy(data: link.url, size: 200),
                const SizedBox(height: 8),
                SelectableText(link.url, textAlign: TextAlign.center),
                const SizedBox(height: 8),
                Text(
                  'Works once. Expires ${formatFull(link.expiresAt)}. '
                  'Whoever uses it can register on your server and is added as your contact.',
                  textAlign: TextAlign.center,
                  style: Theme.of(ctx).textTheme.bodySmall,
                ),
              ],
            ),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () {
              Clipboard.setData(ClipboardData(text: link.url));
              ScaffoldMessenger.of(ctx)
                  .showSnackBar(const SnackBar(content: Text('Link copied')));
            },
            child: const Text('Copy link'),
          ),
          FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('Done')),
        ],
      ),
    );
