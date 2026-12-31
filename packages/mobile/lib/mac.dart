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

  /// Whether it can notify this phone.
  bool get notifies => false;
  Future<dynamic> ask(String method, String path, [Object? body]);

  /// What happens on the Mac, from now on. Ends when the connection does.
  Stream<Json> follow();
  void close() {}

  /// Looks for the closest way to the Mac again.
  void again() {}

  /// What the Mac says of the way to it from another network, if there is one.
  void learn(String? relay) {}
}

/// What the code on the screen of the Mac says, then what the phone keeps.
class Address {
  Address(this.name, this.hosts, this.port, this.key, this.secret, [this.relay]);
  final String name;
  final List<String> hosts;
  final int port;

  /// The SHA-256 of the certificate of the Mac.
  final String key;

  /// The code to pair with, then what the phone signs in with.
  final String secret;

  /// Where the Mac is found from another network.
  final String? relay;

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
        said['relay'] as String?,
      );
    } on FormatException {
      return null;
    } on TypeError {
      return null;
    }
  }

  String write() => jsonEncode({
    'arccode': 1,
    'name': name,
    'hosts': hosts,
    'port': port,
    'key': key,
    'token': secret,
    'relay': ?relay,
  });
}

class RealMac extends Mac {
  RealMac(this._address, [this.onLearned]) {
    _http.connectionTimeout = const Duration(seconds: 5);
    _http.idleTimeout = const Duration(seconds: 20);
    // Nobody vouches for the Mac. The phone saw its fingerprint on its screen.
    _http.badCertificateCallback = (certificate, _, _) {
      final own = base64Url.encode(sha256.convert(certificate.der).bytes);
      return own.replaceAll('=', '') == address.key;
    };
  }

  Address _address;
  Address get address => _address;

  /// Called with what to keep instead.
  final void Function(Address)? onLearned;
  Bridge? _bridge;
  final _http = HttpClient(
    context: SecurityContext(withTrustedRoots: false)..minimumTlsProtocolVersion = TlsProtocolVersion.tls1_3,
  );

  /// Where the Mac answers, with its port.
  String? _host;

  @override
  void again() => _host = null;

  @override
  void learn(String? relay) {
    final own = _address;
    if (relay == own.relay) return;
    _address = Address(own.name, own.hosts, own.port, own.key, own.secret, relay);
    _bridge?.close();
    _bridge = null;
    onLearned?.call(_address);
  }

  @override
  String get name => address.name;
  @override
  bool get notifies => address.relay != null;

  /// The first address of the Mac that answers. The relay only gets its chance when the network
  /// here has said nothing for a while.
  Future<String> _find() async {
    final known = _host;
    if (known != null) return known;
    final found = Completer<String>();
    final missed = Completer<void>();
    final relay = address.relay;
    var left = address.hosts.length;
    Future<void> attempt(String place) async {
      final request = await _http.openUrl('GET', _at(place, '/api/info'));
      final answer = await request.close();
      await answer.drain<void>();
      if (!found.isCompleted) found.complete(place);
    }

    if (left == 0) missed.complete();
    for (final host in address.hosts) {
      unawaited(() async {
        try {
          await attempt('$host:${address.port}');
        } on IOException {
          left -= 1;
          if (left == 0) missed.complete();
        }
      }());
    }
    unawaited(() async {
      if (relay != null) {
        await Future.any([missed.future, Future<void>.delayed(const Duration(milliseconds: 1500))]);
        if (found.isCompleted) return;
        try {
          final bridge = _bridge ??= await Bridge.open(relay);
          await attempt('127.0.0.1:${bridge.port}').timeout(const Duration(seconds: 12));
          return;
        } on IOException {
          // The network here may still answer.
        } on TimeoutException {
          // The same.
        }
      }
      await missed.future;
      if (!found.isCompleted) found.completeError(Unreachable());
    }());
    return _host = await found.future;
  }

  Uri _at(String place, String path) => Uri.parse('https://$place$path');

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
        // A side answer may already have consumed quota before the connection failed.
        if (again || path.endsWith('/btw')) throw Unreachable();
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
    try {
      await for (final line in lines) {
        if (line.startsWith('data:')) yield jsonDecode(line.substring(5)) as Json;
      }
    } on IOException {
      // A cut ends the events. Nobody listens to this error once the app has closed the link.
    }
  }

  /// Makes this phone known to the Mac that shows `code`.
  static Future<Address> pair(Address code, String phone) async {
    final mac = RealMac(code);
    try {
      final said = await mac.ask('POST', '/pair', {'code': code.secret, 'name': phone}) as Json;
      final token = said['token'] as String;
      return Address(said['computer'] as String, code.hosts, code.port, code.key, token, code.relay);
    } finally {
      mac.close();
    }
  }

  @override
  void close() {
    _http.close(force: true);
    _bridge?.close();
  }
}

/// An address on this phone that leads to the Mac through the relay. What goes through is the
/// encrypted connection to the Mac: neither the relay nor another app here can read it.
class Bridge {
  Bridge._(this._server, this._relay) {
    _server.listen(_carry);
  }
  final ServerSocket _server;
  final String _relay;
  int get port => _server.port;

  static Future<Bridge> open(String relay) async =>
      Bridge._(await ServerSocket.bind(InternetAddress.loopbackIPv4, 0), relay);

  Future<void> _carry(Socket near) async {
    WebSocket? far;
    try {
      final way = await WebSocket.connect(
        _relay,
        compression: CompressionOptions.compressionOff,
      ).timeout(const Duration(seconds: 10));
      far = way..pingInterval = const Duration(seconds: 20);
      final said = StreamIterator<dynamic>(way);
      // The relay says when the Mac is there.
      if (!await said.moveNext().timeout(const Duration(seconds: 10)) || said.current != 'ready') return;
      final sent = way.addStream(near).then((_) => way.close(), onError: (Object _) => way.close());
      while (await said.moveNext()) {
        if (said.current case final List<int> bytes) near.add(bytes);
      }
      await near.flush();
      near.destroy();
      await sent;
    } on IOException {
      // Whoever asked sees the connection end.
    } on TimeoutException {
      // The same.
    } finally {
      near.destroy();
      unawaited(far?.close());
    }
  }

  void close() => unawaited(_server.close());
}
