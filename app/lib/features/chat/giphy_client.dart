import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

// A public client credential, not a secret. With no build-time key, GIPHY is
// disabled. Never fall back to a shared key or the messenger server.
const giphySearchApiKey = String.fromEnvironment('GIPHY_SEARCH_API_KEY');
const giphyLookupApiKey = String.fromEnvironment('GIPHY_LOOKUP_API_KEY');
const giphySearchMaxLength = 50;

final _badIdCharacter = RegExp(r'[^a-zA-Z0-9]');
final _mediaHost = RegExp(r'^media[0-9]*\.giphy\.com$');
final _creditUsername = RegExp(r'^[a-zA-Z0-9_.-]{1,64}$');
final _creditHost = RegExp(r'^[a-zA-Z0-9]+(?:[.-][a-zA-Z0-9]+)+$');

// Match the MLS content validator before using an incoming ID in a request.
bool isGiphyId(String id) =>
    id.isNotEmpty && id.length <= 64 && !_badIdCharacter.hasMatch(id);

bool isGiphySearchQuery(String query) =>
    query.trim().isNotEmpty && query.runes.length <= giphySearchMaxLength;

Uri giphySearchUri(String apiKey, String query) {
  if (apiKey.isEmpty || !isGiphySearchQuery(query)) {
    throw const GiphyException();
  }
  return Uri.https('api.giphy.com', '/v1/gifs/search', {
    'api_key': apiKey,
    'q': query,
    'limit': '12',
    'rating': 'g',
  });
}

Uri giphyLookupUri(String apiKey, String gifId) {
  if (apiKey.isEmpty || !isGiphyId(gifId)) throw const GiphyException();
  return Uri.https('api.giphy.com', '/v1/gifs/$gifId', {
    'api_key': apiKey,
    'rating': 'g',
  });
}

bool _isGiphyMediaUri(Uri uri) =>
    uri.isScheme('https') &&
    _mediaHost.hasMatch(uri.host) &&
    uri.port == 443 &&
    uri.userInfo.isEmpty &&
    !uri.hasFragment;

class GiphyResult {
  const GiphyResult(this.id, this.title, this.uri, this.credit);

  final String id;
  final String title;
  final Uri uri;
  final String? credit;
}

Uri? _rendition(Object? entry, List<String> variants) {
  if (entry is! Map) return null;
  final images = entry['images'];
  if (images is! Map) return null;
  for (final variant in variants) {
    final image = images[variant];
    final url = image is Map ? image['url'] : null;
    if (url is! String) continue;
    final uri = Uri.tryParse(url);
    // Retain the full provider URL, including all query parameters.
    if (uri != null && uri.toString() == url && _isGiphyMediaUri(uri)) {
      return uri;
    }
  }
  return null;
}

List<GiphyResult> parseGiphySearch(Object? payload) {
  final data = payload is Map ? payload['data'] : null;
  if (data is! List) throw const GiphyException();
  return [
    for (final item in data)
      ?_result(item, const ['fixed_height_small', 'fixed_height']),
  ];
}

GiphyResult? _result(Object? item, List<String> variants) {
  if (item is! Map) return null;
  final id = item['id'];
  if (id is! String || !isGiphyId(id)) return null;
  final uri = _rendition(item, variants);
  if (uri == null) return null;
  final title = item['title'];
  return GiphyResult(id, title is String ? title : '', uri, _credit(item));
}

String? _credit(Map<dynamic, dynamic> item) {
  final user = item['user'];
  for (final name in [item['username'], if (user is Map) user['username']]) {
    if (name is String && _creditUsername.hasMatch(name)) return '@$name';
  }
  final domain = item['source_tld'];
  if (domain is String &&
      domain.length <= 253 &&
      _creditHost.hasMatch(domain)) {
    return domain;
  }
  for (final source in [item['source_post_url'], item['source']]) {
    if (source is! String || source.length > 2048) continue;
    final uri = Uri.tryParse(source);
    if (uri != null &&
        (uri.isScheme('http') || uri.isScheme('https')) &&
        uri.userInfo.isEmpty &&
        _creditHost.hasMatch(uri.host)) {
      return uri.host;
    }
  }
  return null;
}

GiphyResult parseGiphyLookup(Object? payload, String expectedId) {
  final data = payload is Map ? payload['data'] : null;
  final result = _result(data, const [
    'downsized_medium',
    'downsized',
    'fixed_height',
  ]);
  if (result == null || result.id != expectedId) throw const GiphyException();
  return result;
}

/// A scoped client for the active picker or the explicitly loaded bubble.
/// Its public request methods take only a query, GIF ID or provider rendition.
class GiphyClient {
  GiphyClient({required this._apiKey});

  final String _apiKey;
  final _active = <HttpClient>{};
  bool _closed = false;

  bool get enabled => _apiKey.isNotEmpty;

  Future<List<GiphyResult>> search(String query) async =>
      parseGiphySearch(await _json(giphySearchUri(_apiKey, query)));

  Future<GiphyResult> resolve(String gifId) async =>
      parseGiphyLookup(await _json(giphyLookupUri(_apiKey, gifId)), gifId);

  Future<Uint8List> loadMedia(Uri uri) async {
    if (!enabled || !_isGiphyMediaUri(uri)) throw const GiphyException();
    return _get(uri, mimeType: 'image/gif', maxBytes: 6 * 1024 * 1024);
  }

  Future<Object?> _json(Uri uri) async {
    final bytes = await _get(
      uri,
      mimeType: 'application/json',
      maxBytes: 1024 * 1024,
    );
    try {
      return jsonDecode(utf8.decode(bytes));
    } on FormatException {
      throw const GiphyException();
    }
  }

  Future<Uint8List> _get(
    Uri uri, {
    required String mimeType,
    required int maxBytes,
  }) async {
    if (_closed) throw const GiphyException();
    final client = HttpClient()
      ..findProxy = null
      ..userAgent = null;
    _active.add(client);
    try {
      return await _read(
        client,
        uri,
        mimeType,
        maxBytes,
      ).timeout(const Duration(seconds: 15));
    } on Exception {
      // Do not surface transport errors that may contain the URL/key or query.
      throw const GiphyException();
    } finally {
      _active.remove(client);
      client.close(force: true);
    }
  }

  Future<Uint8List> _read(
    HttpClient client,
    Uri uri,
    String mimeType,
    int maxBytes,
  ) async {
    final request = await client.getUrl(uri);
    request.followRedirects = false;
    request.headers.set(HttpHeaders.cacheControlHeader, 'no-store');
    final response = await request.close();
    if (response.statusCode != HttpStatus.ok ||
        response.headers.contentType?.mimeType != mimeType ||
        response.contentLength > maxBytes) {
      throw const GiphyException();
    }
    final bytes = BytesBuilder(copy: false);
    await for (final chunk in response) {
      if (bytes.length + chunk.length > maxBytes) throw const GiphyException();
      bytes.add(chunk);
    }
    return bytes.takeBytes();
  }

  void close() {
    _closed = true;
    for (final client in _active) {
      client.close(force: true);
    }
    _active.clear();
  }
}

class GiphyException implements Exception {
  const GiphyException();
}
