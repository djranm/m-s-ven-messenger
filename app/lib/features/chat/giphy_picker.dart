import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart' show SynchronousFuture;
import 'package:material_ui/material_ui.dart';

import '../../l10n/l10n.dart';
import 'giphy_client.dart';

/// Opens an idle picker. Only an explicit Search submits the typed query.
Future<String?> showGiphyPicker(
  BuildContext context, {
  String apiKey = giphySearchApiKey,
}) async {
  if (apiKey.isEmpty) return null;
  return showDialog<String>(
    context: context,
    builder: (_) => Dialog(
      insetPadding: const EdgeInsets.symmetric(horizontal: 16, vertical: 16),
      child: SizedBox(width: 460, height: 460, child: _GiphyPicker(apiKey)),
    ),
  );
}

class _GiphyPicker extends StatefulWidget {
  const _GiphyPicker(this.apiKey);

  final String apiKey;

  @override
  State<_GiphyPicker> createState() => _GiphyPickerState();
}

class _GiphyPickerState extends State<_GiphyPicker> {
  final _query = TextEditingController();
  late final _client = GiphyClient(apiKey: widget.apiKey);
  List<GiphyResult>? _results;
  bool _searching = false;
  bool _failed = false;
  int _searchGeneration = 0;

  Future<void> _search() async {
    final query = _query.text;
    if (_searching || !isGiphySearchQuery(query)) return;
    FocusScope.of(context).unfocus();
    setState(() {
      _searching = true;
      _failed = false;
      _results = null;
      _searchGeneration++;
    });
    try {
      final results = await _client.search(query);
      if (mounted) setState(() => _results = results);
    } on GiphyException {
      if (mounted) setState(() => _failed = true);
    } finally {
      if (mounted) setState(() => _searching = false);
    }
  }

  @override
  void dispose() {
    _client.close();
    _query.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final results = _results;
    return CustomScrollView(
      keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
      slivers: [
        SliverPadding(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 12),
          sliver: SliverToBoxAdapter(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        l.giphyPickerTitle,
                        style: Theme.of(context).textTheme.titleLarge,
                      ),
                    ),
                    IconButton(
                      tooltip: MaterialLocalizations.of(context)
                          .closeButtonTooltip,
                      onPressed: () => Navigator.of(context).pop(),
                      icon: const Icon(Icons.close),
                    ),
                  ],
                ),
                const _GiphyAttribution(),
                const SizedBox(height: 8),
                Text(l.giphySearchDisclosure),
                const SizedBox(height: 12),
                TextField(
                  controller: _query,
                  maxLength: giphySearchMaxLength,
                  autocorrect: false,
                  enableSuggestions: false,
                  enableIMEPersonalizedLearning: false,
                  textInputAction: TextInputAction.search,
                  decoration: InputDecoration(
                    labelText: l.giphySearch,
                    border: const OutlineInputBorder(),
                  ),
                  onChanged: (_) => setState(() {}),
                  onSubmitted: (_) => _search(),
                ),
                FilledButton(
                  onPressed: !_searching && isGiphySearchQuery(_query.text)
                      ? _search
                      : null,
                  child: Text(l.giphySearch),
                ),
              ],
            ),
          ),
        ),
        if (_searching)
          const SliverToBoxAdapter(
            child: Center(child: CircularProgressIndicator()),
          )
        else if (_failed || (results != null && results.isEmpty))
          SliverToBoxAdapter(
            child: Center(
              child: Text(_failed ? l.giphySearchFailed : l.giphyNoResults),
            ),
          )
        else if (results != null)
          SliverPadding(
            padding: const EdgeInsets.fromLTRB(16, 0, 16, 16),
            sliver: SliverGrid.builder(
              key: ValueKey(_searchGeneration),
              gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                maxCrossAxisExtent: 150,
                crossAxisSpacing: 6,
                mainAxisSpacing: 6,
                childAspectRatio: 1.3,
              ),
              itemCount: results.length,
              itemBuilder: (context, index) {
                final result = results[index];
                final label = result.title.isEmpty
                    ? l.giphyMediaLabel
                    : result.title;
                return Tooltip(
                  message: label,
                  excludeFromSemantics: true,
                  child: InkWell(
                    onTap: () => Navigator.of(context).pop(result.id),
                    child: _GiphyPreview(
                      client: _client,
                      result: result,
                      label: label,
                    ),
                  ),
                );
              },
            ),
          ),
      ],
    );
  }
}

class _GiphyPreview extends StatefulWidget {
  const _GiphyPreview({
    required this.client,
    required this.result,
    required this.label,
  });

  final GiphyClient client;
  final GiphyResult result;
  final String label;

  @override
  State<_GiphyPreview> createState() => _GiphyPreviewState();
}

class _GiphyPreviewState extends State<_GiphyPreview> {
  late final _bytes = widget.client.loadMedia(widget.result.uri);

  @override
  Widget build(BuildContext context) {
    final credit = widget.result.credit;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Expanded(
          child: Semantics(
            label: widget.label,
            child: FutureBuilder<Uint8List>(
              future: _bytes,
              builder: (_, snapshot) => snapshot.hasData
                  ? _GiphyImage(bytes: snapshot.data!, fit: BoxFit.cover)
                  : const ColoredBox(
                      color: Colors.black12,
                      child: Center(child: Icon(Icons.gif)),
                    ),
            ),
          ),
        ),
        if (credit != null) _GiphyCredit(credit),
      ],
    );
  }
}

/// Render inside the typed GIF bubble, keyed by message ID. Receiving or
/// rebuilding the bubble does not resolve URLs or fetch media.
class GiphyGifMedia extends StatefulWidget {
  const GiphyGifMedia({
    super.key,
    required this.gifId,
    this.apiKey = giphyLookupApiKey,
  });

  final String gifId;
  final String apiKey;

  @override
  State<GiphyGifMedia> createState() => _GiphyGifMediaState();
}

class _GiphyGifMediaState extends State<GiphyGifMedia> {
  GiphyClient? _request;
  Uint8List? _bytes;
  String? _credit;
  bool _failed = false;

  @override
  void didUpdateWidget(GiphyGifMedia oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.gifId != widget.gifId || oldWidget.apiKey != widget.apiKey) {
      _request?.close();
      _request = null;
      _bytes = null;
      _credit = null;
      _failed = false;
    }
  }

  Future<void> _load() async {
    if (_request != null || widget.apiKey.isEmpty || !isGiphyId(widget.gifId)) {
      return;
    }
    final client = GiphyClient(apiKey: widget.apiKey);
    setState(() {
      _request = client;
      _failed = false;
    });
    try {
      final result = await client.resolve(widget.gifId);
      final bytes = await client.loadMedia(result.uri);
      if (mounted && identical(_request, client)) {
        setState(() {
          _bytes = bytes;
          _credit = result.credit;
        });
      }
    } on GiphyException {
      if (mounted && identical(_request, client)) {
        setState(() => _failed = true);
      }
    } finally {
      client.close();
      if (mounted && identical(_request, client)) {
        setState(() => _request = null);
      }
    }
  }

  @override
  void dispose() {
    _request?.close();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final bytes = _bytes;
    final credit = _credit;
    return ConstrainedBox(
      constraints: const BoxConstraints(maxWidth: 260),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (bytes != null) ...[
            SizedBox(
              width: 260,
              height: 174,
              child: _GiphyImage(bytes: bytes, label: l.giphyMediaLabel),
            ),
            if (credit != null) _GiphyCredit(credit),
          ] else if (widget.apiKey.isEmpty || !isGiphyId(widget.gifId))
            Text(l.giphyUnavailable)
          else if (_request != null)
            const Padding(
              padding: EdgeInsets.all(8),
              child: CircularProgressIndicator(),
            )
          else ...[
            Text(_failed ? l.giphyLoadFailed : l.giphyLoadDisclosure),
            TextButton.icon(
              onPressed: _load,
              icon: const Icon(Icons.gif),
              label: Text(l.giphyLoad),
            ),
          ],
          const SizedBox(height: 4),
          const _GiphyAttribution(),
        ],
      ),
    );
  }
}

class _GiphyCredit extends StatelessWidget {
  const _GiphyCredit(this.credit);

  final String credit;

  @override
  Widget build(BuildContext context) => Text(
    credit,
    maxLines: 1,
    overflow: TextOverflow.ellipsis,
    style: Theme.of(context).textTheme.bodySmall,
  );
}

class _GiphyAttribution extends StatelessWidget {
  const _GiphyAttribution();

  @override
  Widget build(BuildContext context) => Image.asset(
    // Official attribution mark from GIPHY's developer attribution pack.
    'assets/giphy_powered.png',
    width: 140,
    semanticLabel: 'Powered by GIPHY',
    errorBuilder: (_, _, _) => const Text('Powered by GIPHY'),
  );
}

class _GiphyImage extends StatelessWidget {
  const _GiphyImage({
    required this.bytes,
    this.fit = BoxFit.contain,
    this.label,
  });

  final Uint8List bytes;
  final BoxFit fit;
  final String? label;

  @override
  Widget build(BuildContext context) => Image(
    image: _UncachedGif(bytes),
    fit: fit,
    semanticLabel: label,
    excludeFromSemantics: label == null,
    errorBuilder: (_, _, _) => label == null
        ? const Center(child: Icon(Icons.gif))
        : Center(child: Text(context.l10n.giphyLoadFailed)),
  );
}

// Bypass Flutter's global image cache. The active widget owns bytes only for
// display; there is no persistent or shared cache of GIF bytes or URLs.
class _UncachedGif extends ImageProvider<Uint8List> {
  const _UncachedGif(this.bytes);

  final Uint8List bytes;

  @override
  Future<Uint8List> obtainKey(ImageConfiguration configuration) =>
      SynchronousFuture(bytes);

  @override
  void resolveStreamForKey(
    ImageConfiguration configuration,
    ImageStream stream,
    Uint8List key,
    ImageErrorListener handleError,
  ) {
    if (stream.completer != null) return;
    stream.setCompleter(
      MultiFrameImageStreamCompleter(codec: _decode(key), scale: 1),
    );
  }

  Future<ui.Codec> _decode(Uint8List key) async =>
      PaintingBinding.instance.instantiateImageCodecWithSize(
        await ui.ImmutableBuffer.fromUint8List(key),
      );

  @override
  bool operator ==(Object other) =>
      other is _UncachedGif && identical(bytes, other.bytes);

  @override
  int get hashCode => identityHashCode(bytes);
}
