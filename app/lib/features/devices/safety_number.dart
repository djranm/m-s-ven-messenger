// Safety number (60 digits + QR), verify / unverify, compare with theirs.
import 'dart:convert';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';
import 'package:qr_flutter/qr_flutter.dart';

import '../../app/app_controller.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import 'qr_scan.dart';

/// "12345 67890 …" in rows of four groups.
List<String> safetyNumberRows(String digits) {
  final groups = <String>[];
  for (var i = 0; i < digits.length; i += 5) {
    groups.add(digits.substring(i, (i + 5).clamp(0, digits.length)));
  }
  final rows = <String>[];
  for (var i = 0; i < groups.length; i += 4) {
    rows.add(groups.sublist(i, (i + 4).clamp(0, groups.length)).join('  '));
  }
  return rows;
}

class SafetyNumberScreen extends StatefulWidget {
  const SafetyNumberScreen({super.key, required this.accountId});

  final AccountId accountId;

  @override
  State<SafetyNumberScreen> createState() => _SafetyNumberScreenState();
}

class _SafetyNumberScreenState extends State<SafetyNumberScreen> {
  late final AppController app = context.read<AppController>();
  SafetyNumber? _sn;
  String? _error;

  @override
  void initState() {
    super.initState();
    app.core.safetyNumber(widget.accountId).then((sn) {
      if (mounted) setState(() => _sn = sn);
    }, onError: (Object e) {
      if (mounted) setState(() => _error = e is CoreError ? e.message : '$e');
    });
  }

  Future<void> _compare() async {
    final sn = _sn;
    if (sn == null) return;
    final code = await scanOrPasteCode(context,
        title: "Their safety number",
        hint: 'Paste the code from their safety-number screen ("Copy code"), or the 60 digits.');
    if (code == null || !mounted) return;
    final mine = utf8.decode(sn.qr, allowMalformed: true);
    final digits = code.replaceAll(RegExp(r'\s'), '');
    final match = code.trim() == mine || digits == sn.digits;
    if (match) {
      if (await confirm(context,
          title: 'Numbers match',
          body: 'Mark ${app.nameOf(widget.accountId)} as verified?',
          action: 'Mark verified')) {
        if (mounted) {
          await guard(context, () => app.core.markVerified(widget.accountId, true));
        }
      }
    } else {
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text("Numbers don't match"),
          content: const Text('Make sure you are comparing with the right person. '
              'If they recently reinstalled, their number changes.'),
          actions: [
            FilledButton(onPressed: () => Navigator.pop(ctx), child: const Text('OK')),
          ],
        ),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final c = app.contact(widget.accountId);
    final t = Theme.of(context);
    final name = app.nameOf(widget.accountId);
    final sn = _sn;
    return Scaffold(
      appBar: AppBar(title: Text('Safety number · $name')),
      body: Constrained(
        maxWidth: 520,
        child: _error != null
            ? Center(child: Text(_error!))
            : sn == null
                ? const Center(child: CircularProgressIndicator())
                : ListView(
                    padding: const EdgeInsets.all(16),
                    children: [
                      if (c?.keyChanged ?? false)
                        Card(
                          color: t.colorScheme.errorContainer,
                          child: Padding(
                            padding: const EdgeInsets.all(12),
                            child: Text(
                              "$name's safety number changed. Compare it again, in person or "
                              'over a call, before trusting the chat.',
                              style: TextStyle(color: t.colorScheme.onErrorContainer),
                            ),
                          ),
                        ),
                      Text(
                        'If these numbers match on both phones or computers, your chat with '
                        '$name is end-to-end encrypted with nobody in between.',
                      ),
                      const SizedBox(height: 16),
                      Center(
                        child: Container(
                          padding: const EdgeInsets.all(12),
                          color: Colors.white,
                          child: QrImageView.withQr(
                            qr: QrCode.fromUint8List(
                                data: sn.qr, errorCorrectLevel: QrErrorCorrectLevel.M),
                            size: 200,
                            backgroundColor: Colors.white,
                            semanticsLabel: 'Safety number QR code',
                          ),
                        ),
                      ),
                      const SizedBox(height: 16),
                      Center(
                        child: SelectableText(
                          safetyNumberRows(sn.digits).join('\n'),
                          textAlign: TextAlign.center,
                          style: t.textTheme.titleMedium?.copyWith(
                            fontFamily: 'monospace',
                            fontFamilyFallback: const ['Consolas', 'Menlo', 'DejaVu Sans Mono'],
                            letterSpacing: 1.5,
                            height: 1.6,
                          ),
                        ),
                      ),
                      Center(
                        child: TextButton.icon(
                          icon: const Icon(Icons.copy, size: 18),
                          label: const Text('Copy code'),
                          onPressed: () {
                            Clipboard.setData(
                                ClipboardData(text: utf8.decode(sn.qr, allowMalformed: true)));
                            ScaffoldMessenger.of(context)
                                .showSnackBar(const SnackBar(content: Text('Code copied')));
                          },
                        ),
                      ),
                      const SizedBox(height: 8),
                      OutlinedButton.icon(
                        icon: Icon(canScanQr ? Icons.qr_code_scanner : Icons.content_paste),
                        label: Text(canScanQr ? 'Scan their code' : 'Compare with their code'),
                        onPressed: _compare,
                      ),
                      const SizedBox(height: 8),
                      SwitchListTile(
                        key: const ValueKey('verified-switch'),
                        title: const Text('Verified'),
                        subtitle: const Text('Shows a check next to their name'),
                        secondary: Icon(Icons.verified,
                            color: (c?.verified ?? false) ? t.colorScheme.primary : null),
                        value: c?.verified ?? false,
                        onChanged: c == null
                            ? null
                            : (v) => guard(context, () => app.core.markVerified(widget.accountId, v)),
                      ),
                    ],
                  ),
      ),
    );
  }
}
