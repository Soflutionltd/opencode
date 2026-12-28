import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';

typedef Json = Map<String, dynamic>;

/// The Mac answered no.
class Refused implements Exception {
  Refused(this.status, this.message);
  final int status;
  final String message;

  /// The Mac no longer knows this phone.
  bool get forgotten => status == 401;
}

/// No address of the Mac answers.
class Unreachable implements Exception {}

/// A computer that runs ArcCode, or the demonstration.
abstract class Mac {
  String get name;
  bool get demo => false;
  Future<dynamic> ask(String method, String path, [Object? body]);

  /// What happens on the Mac, from now on. Ends when the connection does.
  Stream<Json> follow();
  void close() {}
}

/// What the code on the screen of the Mac says, then what the phone keeps.
class Address {
  Address(this.name, this.hosts, this.port, this.key, this.secret);
  final String name;
  final List<String> hosts;
  final int port;

  /// The SHA-256 of the certificate of the Mac.
  final String key;

  /// The code to pair with, then what the phone signs in with.
  final String secret;

  static Address? read(String text, String secret) {
    try {
      final said = jsonDecode(text) as Json;
      if (said['arccode'] != 1) return null;
      return Address(
        said['name'] as String,
        List<String>.from(said['hosts'] as List),
        said['port'] as int,
        said['key'] as String,
        said[secret] as String,
      );
    } on FormatException {
      return null;
    } on TypeError {
      return null;
    }
  }

  String write() =>
      jsonEncode({'arccode': 1, 'name': name, 'hosts': hosts, 'port': port, 'key': key, 'token': secret});
}

class RealMac extends Mac {
  RealMac(this.address) {
    _http.connectionTimeout = const Duration(seconds: 5);
    _http.idleTimeout = const Duration(seconds: 20);
    // Nobody vouches for the Mac. The phone saw its fingerprint on its screen.
    _http.badCertificateCallback = (certificate, _, _) {
      final own = base64Url.encode(sha256.convert(certificate.der).bytes);
      return own.replaceAll('=', '') == address.key;
    };
  }

  final Address address;
  final _http = HttpClient(
    context: SecurityContext(withTrustedRoots: false)..minimumTlsProtocolVersion = TlsProtocolVersion.tls1_3,
  );
  String? _host;

  @override
  String get name => address.name;

  /// The first address of the Mac that answers.
  Future<String> _find() async {
    final known = _host;
    if (known != null) return known;
    final found = Completer<String>();
    var left = address.hosts.length;
    if (left == 0) throw Unreachable();
    for (final host in address.hosts) {
      unawaited(() async {
        try {
          final request = await _http.openUrl('GET', _at(host, '/api/info'));
          final answer = await request.close();
          await answer.drain<void>();
          if (!found.isCompleted) found.complete(host);
        } on IOException {
          left -= 1;
          if (left == 0 && !found.isCompleted) found.completeError(Unreachable());
        }
      }());
    }
    return _host = await found.future;
  }

  Uri _at(String host, String path) => Uri.parse('https://$host:${address.port}$path');

  Future<HttpClientResponse> _send(String method, String path, Object? body) async {
    for (var again = false; ; again = true) {
      final host = await _find();
      try {
        final request = await _http.openUrl(method, _at(host, path));
        request.headers.set('authorization', 'Bearer ${address.secret}');
        if (body != null) {
          request.headers.contentType = ContentType.json;
          request.add(utf8.encode(jsonEncode(body)));
        }
        return await request.close();
      } on IOException {
        // The Mac may have another address since. What was asked carries its own id, so that asking
        // twice does it once.
        _host = null;
        if (again) throw Unreachable();
      }
    }
  }

  @override
  Future<dynamic> ask(String method, String path, [Object? body]) async {
    final answer = await _send(method, path, body);
    final String text;
    try {
      text = await answer.transform(utf8.decoder).join();
    } on IOException {
      throw Unreachable();
    }
    final said = text.isEmpty ? null : jsonDecode(text);
    if (answer.statusCode < 300) return said;
    final message = said is Json ? said['message'] : null;
    throw Refused(answer.statusCode, message is String ? message : 'HTTP ${answer.statusCode}');
  }

  @override
  Stream<Json> follow() async* {
    final answer = await _send('GET', '/api/event', null);
    if (answer.statusCode != 200) throw Refused(answer.statusCode, '');
    // The Mac says something every 15 seconds at least.
    final lines = answer
        .timeout(const Duration(seconds: 40))
        .transform(utf8.decoder)
        .transform(const LineSplitter());
    await for (final line in lines) {
      if (line.startsWith('data:')) yield jsonDecode(line.substring(5)) as Json;
    }
  }

  /// Makes this phone known to the Mac that shows `code`.
  static Future<Address> pair(Address code, String phone) async {
    final mac = RealMac(code);
    try {
      final said = await mac.ask('POST', '/pair', {'code': code.secret, 'name': phone}) as Json;
      return Address(said['computer'] as String, code.hosts, code.port, code.key, said['token'] as String);
    } finally {
      mac.close();
    }
  }

  @override
  void close() => _http.close(force: true);
}
