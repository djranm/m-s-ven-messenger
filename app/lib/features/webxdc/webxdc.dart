import 'package:flutter/foundation.dart' show listEquals;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'whiteboard.dart';

const webxdcMimeType = 'application/x-webxdc';
const maxWebxdcPackageBytes = 8 * 1024 * 1024;
const _whiteboardAsset = 'assets/webxdc/whiteboard.xdc';

bool isWebxdcAttachment(String fileName, String mimeType) =>
    fileName.toLowerCase().endsWith('.xdc') ||
    mimeType.trim().toLowerCase() == webxdcMimeType;

Future<Uint8List> bundledWhiteboard() async {
  final data = await rootBundle.load(_whiteboardAsset);
  return data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
}

/// Only a bit-for-bit match selects the compiled native renderer. Filenames,
/// manifest claims, and any other packages are never interpreted as code.
bool isBundledWhiteboard(Uint8List bytes, Uint8List shipped) =>
    listEquals(bytes, shipped);

Future<void> showWebxdc(
  BuildContext context, {
  required Uint8List bytes,
  required Future<List<String>> Function() read,
  required Future<void> Function(String payload) append,
}) async {
  final shipped = await bundledWhiteboard();
  if (!context.mounted) return;
  if (!isBundledWhiteboard(bytes, shipped)) {
    await showDialog<void>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Webxdc package'),
        content: const Text(
          'Only the bundled whiteboard can open here. This package was not run.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: const Text('Close'),
          ),
        ],
      ),
    );
    return;
  }
  await Navigator.of(context).push<void>(
    MaterialPageRoute<void>(
      builder: (_) => WhiteboardPage(read: read, append: append),
    ),
  );
}
