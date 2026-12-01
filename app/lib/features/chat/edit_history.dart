// Bottom sheet with every version of an edited message (F047).
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/prefs.dart';
import '../../core/core_api.dart';
import '../../l10n/l10n.dart';
import 'markdown.dart';

Future<void> showEditHistory(BuildContext context, ConversationId conv, MessageView m) {
  final app = context.read<AppController>();
  final emoticons = context.read<UiPrefs>().emoticons;
  final versions = app.core.editHistory(conv, m.id);
  return showModalBottomSheet<void>(
    context: context,
    isScrollControlled: true,
    showDragHandle: true,
    builder: (ctx) => _EditHistorySheet(
      versions: versions,
      message: m,
      me: app.me,
      emoticons: emoticons,
    ),
  );
}

class _EditHistorySheet extends StatelessWidget {
  const _EditHistorySheet({
    required this.versions,
    required this.message,
    required this.me,
    required this.emoticons,
  });

  final Future<List<EditView>> versions;
  final MessageView message;
  final AccountId? me;
  final bool emoticons;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return SafeArea(
      child: ConstrainedBox(
        constraints: BoxConstraints(maxHeight: MediaQuery.sizeOf(context).height * 0.7),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
              child: Text(context.l10n.editHistory, style: t.textTheme.titleMedium),
            ),
            Flexible(
              child: FutureBuilder<List<EditView>>(
                future: versions,
                builder: (context, snap) {
                  if (snap.hasError) {
                    final e = snap.error;
                    return Padding(
                      padding: const EdgeInsets.all(24),
                      child: Text(e is CoreError ? e.message : context.l10n.editHistoryFailed),
                    );
                  }
                  if (!snap.hasData) {
                    return const Padding(
                      padding: EdgeInsets.all(24),
                      child: Center(child: CircularProgressIndicator()),
                    );
                  }
                  final list = snap.data!;
                  if (list.isEmpty) {
                    return Padding(
                      padding: const EdgeInsets.all(24),
                      child: Text(context.l10n.noEarlierVersions),
                    );
                  }
                  // Newest (current) first, like the message list.
                  final ordered = list.reversed.toList();
                  return ListView.separated(
                    shrinkWrap: true,
                    padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
                    itemCount: ordered.length,
                    separatorBuilder: (_, _) => const Divider(height: 16),
                    itemBuilder: (context, i) {
                      final v = ordered[i];
                      final label = i == 0
                          ? context.l10n.versionCurrent
                          : i == ordered.length - 1
                              ? context.l10n.versionOriginal
                              : context.l10n.versionEdited;
                      return Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text('$label · ${formatFull(v.editedAt)}',
                              style: t.textTheme.labelSmall
                                  ?.copyWith(color: t.colorScheme.onSurfaceVariant)),
                          const SizedBox(height: 4),
                          MessageText(
                            body: v.body,
                            markdown: v.markdown,
                            // Mentions belong to the current text only.
                            mentions: i == 0 ? message.mentions : const [],
                            emoticons: emoticons,
                            me: me,
                            style: t.textTheme.bodyMedium,
                          ),
                        ],
                      );
                    },
                  );
                },
              ),
            ),
          ],
        ),
      ),
    );
  }
}
