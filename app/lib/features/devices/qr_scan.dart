// Getting a code from another device: camera scan on Android (mobile_scanner),
// paste-the-code elsewhere.
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:mobile_scanner/mobile_scanner.dart';
import 'package:qr_flutter/qr_flutter.dart';
import '../../l10n/l10n.dart';

bool get canScanQr => !kIsWeb && defaultTargetPlatform == TargetPlatform.android;

/// Scans a QR code (Android) or asks for the code to be pasted (desktop).
Future<String?> scanOrPasteCode(BuildContext context,
    {required String title, String? hint}) async {
  if (canScanQr) {
    final scanned = await Navigator.of(context).push<String>(
      MaterialPageRoute(builder: (_) => _ScanPage(title: title)),
    );
    if (scanned != null || !context.mounted) return scanned;
  }
  if (!context.mounted) return null;
  return _pasteDialog(context, title: title, hint: hint);
}

Future<String?> _pasteDialog(BuildContext context, {required String title, String? hint}) {
  final ctrl = TextEditingController();
  return showDialog<String>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(hint ?? ctx.l10n.pasteCodeHint),
          const SizedBox(height: 12),
          TextField(
            controller: ctrl,
            autofocus: true,
            minLines: 1,
            maxLines: 3,
            decoration: InputDecoration(
              labelText: context.l10n.code,
              suffixIcon: IconButton(
                tooltip: context.l10n.paste,
                icon: const Icon(Icons.content_paste),
                onPressed: () async {
                  final d = await Clipboard.getData(Clipboard.kTextPlain);
                  if (d?.text != null) ctrl.text = d!.text!.trim();
                },
              ),
            ),
          ),
        ],
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx), child: Text(context.l10n.cancel)),
        FilledButton(
          onPressed: () {
            final t = ctrl.text.trim();
            if (t.isNotEmpty) Navigator.pop(ctx, t);
          },
          child: Text(context.l10n.continueAction),
        ),
      ],
    ),
  );
}

class _ScanPage extends StatefulWidget {
  const _ScanPage({required this.title});
  final String title;

  @override
  State<_ScanPage> createState() => _ScanPageState();
}

class _ScanPageState extends State<_ScanPage> {
  bool _done = false;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Text(widget.title),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: Text(context.l10n.pasteInstead),
          ),
        ],
      ),
      body: MobileScanner(
        onDetect: (capture) {
          if (_done) return;
          for (final b in capture.barcodes) {
            final v = b.rawValue;
            if (v != null && v.isNotEmpty) {
              _done = true;
              Navigator.pop(context, v);
              return;
            }
          }
        },
      ),
    );
  }
}

/// A QR code with a "Copy code" button underneath (for desktop ↔ desktop).
class QrWithCopy extends StatelessWidget {
  const QrWithCopy({super.key, required this.data, this.size = 220, this.caption});

  final String data;
  final double size;
  final String? caption;

  @override
  Widget build(BuildContext context) {
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Container(
          padding: const EdgeInsets.all(12),
          decoration: BoxDecoration(
            color: Colors.white,
            borderRadius: BorderRadius.circular(12),
          ),
          child: QrImageView(
            data: data,
            size: size,
            backgroundColor: Colors.white,
            semanticsLabel: caption ?? context.l10n.qrCode,
          ),
        ),
        if (caption != null) ...[
          const SizedBox(height: 8),
          Text(caption!, textAlign: TextAlign.center),
        ],
        TextButton.icon(
          icon: const Icon(Icons.copy, size: 18),
          label: Text(context.l10n.copyCode),
          onPressed: () {
            Clipboard.setData(ClipboardData(text: data));
            ScaffoldMessenger.of(context)
                .showSnackBar(SnackBar(content: Text(context.l10n.codeCopied)));
          },
        ),
      ],
    );
  }
}
