// Global search: buddies, conversations and messages (local FTS in the
// core), plus opening msv://m/ permalinks.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/routing.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../../l10n/l10n.dart';

class SearchScreen extends StatefulWidget {
  const SearchScreen({super.key});

  @override
  State<SearchScreen> createState() => _SearchScreenState();
}

class _SearchScreenState extends State<SearchScreen> {
  final _q = TextEditingController();
  List<SearchHit> _hits = [];
  int _seq = 0;

  @override
  void dispose() {
    _q.dispose();
    super.dispose();
  }

  Future<void> _search(String q) async {
    final seq = ++_seq;
    if (q.trim().isEmpty) {
      setState(() => _hits = []);
      return;
    }
    final hits = await context.read<AppController>().core.search(q, limit: 100);
    if (mounted && seq == _seq) setState(() => _hits = hits);
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final q = _q.text.trim();
    final ql = q.toLowerCase();
    final isLink = q.startsWith('msv://m/');
    final buddies = q.isEmpty || isLink
        ? <ContactView>[]
        : app.accepted
            .where((c) =>
                c.displayName.toLowerCase().contains(ql) || c.email.toLowerCase().contains(ql))
            .toList();
    final groups = q.isEmpty || isLink
        ? <ConversationView>[]
        : app.conversations
            .where((c) => c.kind == ConversationKind.group && c.title.toLowerCase().contains(ql))
            .toList();

    return Scaffold(
      appBar: AppBar(
        title: TextField(
          key: const ValueKey('global-search'),
          controller: _q,
          autofocus: true,
          decoration: InputDecoration(
            hintText: context.l10n.searchHint,
            border: InputBorder.none,
          ),
          onChanged: (v) {
            setState(() {});
            _search(v);
          },
          onSubmitted: (v) {
            if (v.trim().startsWith('msv://m/')) AppNav.openPermalink(context, v.trim());
          },
        ),
        actions: [
          if (q.isNotEmpty)
            IconButton(
              tooltip: context.l10n.clear,
              icon: const Icon(Icons.clear),
              onPressed: () {
                _q.clear();
                _search('');
              },
            ),
        ],
      ),
      body: Constrained(
        maxWidth: 720,
        child: ListView(
          children: [
            if (isLink)
              ListTile(
                leading: const Icon(Icons.link),
                title: Text(context.l10n.openMessageLink),
                subtitle: Text(q, maxLines: 1, overflow: TextOverflow.ellipsis),
                onTap: () => AppNav.openPermalink(context, q),
              ),
            if (buddies.isNotEmpty) ...[
              SectionHeader(context.l10n.buddies),
              for (final c in buddies)
                ListTile(
                  leading: Avatar(name: c.displayName, image: c.profile?.avatar, presence: c.presence),
                  title: Text(c.displayName),
                  subtitle: Text(presenceLabel(context.l10n, c.presence)),
                  onTap: () => AppNav.openDm(context, c.accountId),
                ),
            ],
            if (groups.isNotEmpty) ...[
              SectionHeader(context.l10n.groups),
              for (final g in groups)
                ListTile(
                  leading: Avatar(name: g.title, image: g.avatar, icon: Icons.group),
                  title: Text(g.title),
                  subtitle: Text(context.l10n.memberCount(g.members)),
                  onTap: () => AppNav.openChat(context, g.id),
                ),
            ],
            if (_hits.isNotEmpty) ...[
              SectionHeader(context.l10n.searchMessagesSection(_hits.length)),
              for (final h in _hits)
                ListTile(
                  leading: const Icon(Icons.chat_bubble_outline),
                  title: _Highlighted(text: h.snippet, query: q),
                  subtitle: Text(
                    '${app.conversation(h.conv)?.title ?? context.l10n.chat} · '
                    '${app.nameOf(h.sender)} · ${formatListTime(context.l10n, h.sentAt)}',
                  ),
                  onTap: () => AppNav.openChat(context, h.conv, at: h.messageId),
                ),
            ],
            if (q.isNotEmpty && !isLink && _hits.isEmpty && buddies.isEmpty && groups.isEmpty)
              Padding(
                padding: const EdgeInsets.all(32),
                child: Center(child: Text(context.l10n.searchNothingFound)),
              ),
            if (q.isEmpty)
              Padding(
                padding: const EdgeInsets.all(32),
                child: Center(
                  child: Text(
                    context.l10n.searchPrivacyNote,
                    textAlign: TextAlign.center,
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class _Highlighted extends StatelessWidget {
  const _Highlighted({required this.text, required this.query});

  final String text;
  final String query;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final i = query.isEmpty ? -1 : text.toLowerCase().indexOf(query.toLowerCase());
    final dir = contentDirection(text);
    if (i < 0) {
      return Text(text,
          textDirection: dir,
          textAlign: layoutStart(context),
          maxLines: 2,
          overflow: TextOverflow.ellipsis);
    }
    return Text.rich(
      TextSpan(children: [
        TextSpan(text: text.substring(0, i)),
        TextSpan(
          text: text.substring(i, i + query.length),
          style: TextStyle(
            fontWeight: FontWeight.w700,
            backgroundColor: t.colorScheme.tertiaryContainer,
          ),
        ),
        TextSpan(text: text.substring(i + query.length)),
      ]),
      textDirection: dir,
      textAlign: layoutStart(context),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    );
  }
}
