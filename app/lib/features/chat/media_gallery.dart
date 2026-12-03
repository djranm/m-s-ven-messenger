import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../core/core_api.dart';

/// Per-conversation media and files gallery from local storage (F127).
class MediaGalleryScreen extends StatefulWidget {
  const MediaGalleryScreen({super.key, required this.conv});
  final ConversationId conv;

  @override
  State<MediaGalleryScreen> createState() => _MediaGalleryScreenState();
}

class _MediaGalleryScreenState extends State<MediaGalleryScreen> {
  MediaFilter _filter = MediaFilter.media;
  List<MessageView> _items = const [];
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() => _loading = true);
    final app = context.read<AppController>();
    try {
      final list = await app.core.conversationMedia(widget.conv, filter: _filter, limit: 200);
      if (mounted) setState(() => _items = list);
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final conv = app.conversation(widget.conv);
    return Scaffold(
      appBar: AppBar(title: Text('${conv?.title ?? 'Chat'} · Media & files')),
      body: Column(
        children: [
          Padding(
            padding: const EdgeInsets.all(12),
            child: SegmentedButton<MediaFilter>(
              segments: const [
                ButtonSegment(value: MediaFilter.media, label: Text('Media')),
                ButtonSegment(value: MediaFilter.files, label: Text('Files')),
                ButtonSegment(value: MediaFilter.voice, label: Text('Voice')),
              ],
              selected: {_filter},
              onSelectionChanged: (s) {
                _filter = s.first;
                _load();
              },
            ),
          ),
          Expanded(
            child: _loading
                ? const Center(child: CircularProgressIndicator())
                : _items.isEmpty
                    ? const Center(child: Text('Nothing shared here yet.'))
                    : ListView.separated(
                        itemCount: _items.length,
                        separatorBuilder: (_, _) => const Divider(height: 1),
                        itemBuilder: (context, i) {
                          final m = _items[i];
                          final att = (m.body as AttachmentBody).attachment;
                          return ListTile(
                            leading: _thumb(att),
                            title: Text(att.fileName, overflow: TextOverflow.ellipsis),
                            subtitle: Text(
                              '${app.nameOf(m.sender)} · ${_fmtBytes(att.size)} · ${formatClock(m.sentAt)}',
                            ),
                            trailing: att.dangerous
                                ? const Icon(Icons.warning_amber, color: Colors.orange)
                                : null,
                          );
                        },
                      ),
          ),
        ],
      ),
    );
  }

  Widget _thumb(AttachmentView att) {
    if (att.thumbnail != null && att.thumbnail!.isNotEmpty) {
      return ClipRRect(
        borderRadius: BorderRadius.circular(6),
        child: Image.memory(
          att.thumbnail!,
          width: 44,
          height: 44,
          fit: BoxFit.cover,
          errorBuilder: (_, _, _) => const Icon(Icons.image_outlined),
        ),
      );
    }
    return Icon(switch (att.kind) {
      AttachmentKind.image => Icons.image_outlined,
      AttachmentKind.voiceNote => Icons.mic_outlined,
      AttachmentKind.videoNote || AttachmentKind.video => Icons.videocam_outlined,
      AttachmentKind.file => Icons.insert_drive_file_outlined,
    });
  }
}

String _fmtBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KB';
  return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
}
