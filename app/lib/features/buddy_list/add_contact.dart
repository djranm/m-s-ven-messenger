// Add a contact by email or invite link; create an invite link to share.
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../core/core_api.dart';
import '../devices/qr_scan.dart';
import '../../l10n/l10n.dart';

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
            ? context.l10n.inviteAccepted
            : context.l10n.requestSent),
      ));
    } on CoreError catch (e) {
      setState(() => _error = e.message);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _scan() async {
    final code = await scanOrPasteCode(context,
        title: context.l10n.inviteLink, hint: context.l10n.inviteLinkHint);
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
      title: Text(context.l10n.addContact),
      content: SizedBox(
        width: 400,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(context.l10n.addContactIntro),
            const SizedBox(height: 12),
            TextField(
              key: const ValueKey('add-contact-field'),
              controller: _input,
              autofocus: true,
              keyboardType: TextInputType.emailAddress,
              decoration: InputDecoration(
                labelText: context.l10n.emailOrInviteLink,
                errorText: _error,
                suffixIcon: IconButton(
                  tooltip: canScanQr ? context.l10n.scanInviteQr : context.l10n.pasteInviteLink,
                  icon: Icon(canScanQr ? Icons.qr_code_scanner : Icons.content_paste),
                  onPressed: _scan,
                ),
              ),
              onSubmitted: (_) => _submit(),
            ),
            const SizedBox(height: 16),
            TextButton.icon(
              icon: const Icon(Icons.link),
              label: Text(context.l10n.inviteSomeoneNew),
              onPressed: _createInvite,
            ),
          ],
        ),
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: Text(context.l10n.cancel)),
        FilledButton(
          onPressed: _busy ? null : _submit,
          child: Text(context.l10n.add),
        ),
      ],
    );
  }
}

/// Shows an invite link with QR and copy button.
Future<void> showInviteLink(BuildContext context, InviteLink link) => showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(context.l10n.inviteLink),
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
                  ctx.l10n.inviteLinkNote(formatFull(link.expiresAt)),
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
                  .showSnackBar(SnackBar(content: Text(context.l10n.linkCopied)));
            },
            child: Text(context.l10n.copyLink),
          ),
          FilledButton(onPressed: () => Navigator.pop(ctx), child: Text(context.l10n.done)),
        ],
      ),
    );
