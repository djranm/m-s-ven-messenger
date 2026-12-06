import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:msv/features/chat/giphy_client.dart';
import 'package:msv/features/chat/giphy_picker.dart';
import 'package:msv/l10n/l10n.dart';

const _key = 'example-build-key';
const _id = 'xT4uQulxzV39haRFjG';
const _preview = 'https://media1.giphy.com/media/$_id/100.gif?cid=a&rid=b&ct=g';
const _media = 'https://media2.giphy.com/media/$_id/giphy.gif?rid=c&ct=g';

Map<String, Object> _gif(String id, {String preview = _preview}) => {
  'id': id,
  'title': 'Wave',
  'username': 'wave_creator',
  'source_tld': 'example.org',
  'images': {
    'fixed_height_small': {'url': preview},
    'downsized_medium': {'url': _media},
  },
};

void main() {
  test(
    'API parameters are limited to build config and the chosen operation',
    () {
      const query = '猫 & api_key=test #?';
      final search = giphySearchUri(_key, query);
      expect(search.scheme, 'https');
      expect(search.host, 'api.giphy.com');
      expect(search.path, '/v1/gifs/search');
      expect(search.queryParameters, {
        'api_key': _key,
        'q': query,
        'rating': 'g',
        'limit': '12',
      });
      final lookup = giphyLookupUri(_key, _id);
      expect(lookup.host, 'api.giphy.com');
      expect(lookup.path, '/v1/gifs/$_id');
      expect(lookup.queryParameters, {'api_key': _key, 'rating': 'g'});
      for (final id in ['', 'a/b', 'a?foo=bar', 'a\n', 'é', 'a' * 65]) {
        expect(() => giphyLookupUri(_key, id), throwsA(isA<GiphyException>()));
      }
      expect(() => giphyLookupUri('', _id), throwsA(isA<GiphyException>()));
      expect(isGiphySearchQuery('   '), isFalse);
      expect(isGiphySearchQuery('a' * 51), isFalse);
    },
  );

  test('render only safe provider renditions, retaining their parameters and order', () {
    final results = parseGiphySearch({
      'data': [
        _gif('first'),
        _gif('outside', preview: 'https://media1.giphy.com.example.org/gif'),
        _gif('insecure', preview: 'http://media1.giphy.com/gif'),
        _gif('credentials', preview: 'https://user@media1.giphy.com/gif'),
        _gif('port', preview: 'https://media1.giphy.com:8080/gif'),
        _gif('noncanonical', preview: '$_preview&arg=%7e'),
        _gif('second'),
      ],
    });
    expect(results.map((item) => item.id), ['first', 'second']);
    expect(results.first.uri.toString(), _preview);
    expect(results.first.credit, '@wave_creator');
    final resolved = parseGiphyLookup({'data': _gif(_id)}, _id);
    expect(resolved.uri.toString(), _media);
    expect(resolved.credit, '@wave_creator');
    expect(
      () => parseGiphyLookup({'data': _gif('different')}, _id),
      throwsA(isA<GiphyException>()),
    );
  });

  test('creator credit falls back to a non-clickable source domain', () {
    final data = _gif(_id)..remove('username');
    GiphyResult resolve() => parseGiphyLookup({'data': data}, _id);

    expect(resolve().credit, 'example.org');
    data
      ..remove('source_tld')
      ..['source_post_url'] = 'https://post.example.net/path?private=1';
    expect(resolve().credit, 'post.example.net');
    data['source_post_url'] = 'https://username@post.example.net/path';
    expect(resolve().credit, isNull);
  });

  testWidgets('picker does not contact GIPHY until search is submitted', (
    tester,
  ) async {
    final requests = <_Request>[];
    await _withGiphy(requests, () async {
      String? picked;
      await tester.pumpWidget(
        _app(
          Builder(
            builder: (context) {
              return TextButton(
                onPressed: () async =>
                    picked = await showGiphyPicker(context, apiKey: _key),
                child: const Text('Open picker'),
              );
            },
          ),
        ),
      );
      await tester.tap(find.text('Open picker'));
      await tester.pumpAndSettle();
      expect(requests, isEmpty);
      await tester.enterText(find.byType(TextField), 'wave & hi');
      await tester.pumpAndSettle();
      expect(requests, isEmpty);
      await tester.tap(find.widgetWithText(FilledButton, 'Search GIFs'));
      await tester.pumpAndSettle();
      expect(requests, hasLength(2));
      expect(requests.first.uri, giphySearchUri(_key, 'wave & hi'));
      expect(requests.map((r) => r.uri.toString()), contains(_preview));
      expect(find.text('@wave_creator'), findsOneWidget);
      await tester.tap(
        find.byWidgetPredicate(
          (widget) => widget is Tooltip && widget.message == 'Wave',
        ),
      );
      await tester.pumpAndSettle();
      expect(picked, _id);
      expect(
        requests.every(
          (r) => !r.followRedirects && r.cacheControl == 'no-store',
        ),
        isTrue,
      );
    });
  });

  testWidgets(
    'received reference stays offline until tapped; consent is per message',
    (tester) async {
      final requests = <_Request>[];
      await _withGiphy(requests, () async {
        await tester.pumpWidget(
          _app(const GiphyGifMedia(gifId: _id, apiKey: _key)),
        );
        await tester.pumpAndSettle();
        expect(find.text('Load GIF'), findsOneWidget);
        expect(requests, isEmpty);
        await tester.tap(find.text('Load GIF'));
        await tester.pumpAndSettle();
        expect(requests.map((r) => r.uri), [
          giphyLookupUri(_key, _id),
          Uri.parse(_media),
        ]);
        expect(find.text('@wave_creator'), findsOneWidget);

        final gif = tester.widget<Image>(
          find.byWidgetPredicate(
            (widget) => widget is Image && widget.semanticLabel == 'GIPHY GIF',
          ),
        );
        final key = await gif.image.obtainKey(ImageConfiguration.empty);
        expect(PaintingBinding.instance.imageCache.containsKey(key), isFalse);

        // Reusing the state for a different reference must not fetch it automatically.
        await tester.pumpWidget(
          _app(const GiphyGifMedia(gifId: 'SecondGif', apiKey: _key)),
        );
        await tester.pumpAndSettle();
        expect(find.text('Load GIF'), findsOneWidget);
        expect(find.text('@wave_creator'), findsNothing);
        expect(requests, hasLength(2));

        await tester.pumpWidget(
          _app(const GiphyGifMedia(gifId: _id, apiKey: '')),
        );
        await tester.pumpAndSettle();
        expect(find.text('GIPHY GIF unavailable'), findsOneWidget);
        expect(find.text('Load GIF'), findsNothing);
        expect(requests, hasLength(2));
      });
    },
  );
}

Widget _app(Widget child) => MaterialApp(
  localizationsDelegates: const [AppLocalizations.delegate],
  home: Scaffold(body: Center(child: child)),
);

Future<void> _withGiphy(List<_Request> requests, Future<void> Function() run) =>
    HttpOverrides.runZoned(run, createHttpClient: (_) => _Client(requests));

class _Client implements HttpClient {
  _Client(this.requests);

  final List<_Request> requests;

  @override
  set findProxy(String Function(Uri)? value) => expect(value, isNull);

  @override
  set userAgent(String? value) => expect(value, isNull);

  @override
  Future<HttpClientRequest> getUrl(Uri url) async => _Request(url, requests);

  @override
  void close({bool force = false}) {}

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _Request implements HttpClientRequest {
  _Request(this.uri, this.requests);

  @override
  final Uri uri;
  final List<_Request> requests;
  final _Headers _headers = _Headers(null);

  @override
  HttpHeaders get headers => _headers;

  String? get cacheControl => _headers.cacheControl;

  @override
  bool followRedirects = true;

  @override
  Future<HttpClientResponse> close() async {
    requests.add(this);
    if (uri.host == 'api.giphy.com') {
      final gif = _gif(_id);
      final data = uri.path.endsWith('/search') ? [gif] : gif;
      return _Response(
        ContentType.json,
        utf8.encode(jsonEncode({'data': data})),
      );
    }
    return _Response(
      ContentType('image', 'gif'),
      base64Decode('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7'),
    );
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _Headers implements HttpHeaders {
  _Headers(this.contentType);

  String? cacheControl;

  @override
  ContentType? contentType;

  @override
  void set(String name, Object value, {bool preserveHeaderCase = false}) {
    if (name == HttpHeaders.cacheControlHeader) cacheControl = value as String;
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

class _Response extends Stream<List<int>> implements HttpClientResponse {
  _Response(ContentType contentType, this.bytes)
    : headers = _Headers(contentType);

  final List<int> bytes;

  @override
  final HttpHeaders headers;

  @override
  int get statusCode => HttpStatus.ok;

  @override
  int get contentLength => bytes.length;

  @override
  StreamSubscription<List<int>> listen(
    void Function(List<int>)? onData, {
    Function? onError,
    void Function()? onDone,
    bool? cancelOnError,
  }) => Stream.value(bytes).listen(
    onData,
    onError: onError,
    onDone: onDone,
    cancelOnError: cancelOnError,
  );

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}
