import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';

import 'live.dart';
import 'mac.dart';
import 'voice.dart';

/// What a conversation waits for.
class Waiting {
  Waiting(Json own)
    : permission = own['kind'] == 'permission',
      session = own['sessionID'] as String,
      text = own['text'] as String? ?? '',
      id = own['id'] as String? ?? '',
      field = own['field'] as Json?;
  final bool permission;
  final String id;

  /// The only choice it asks for, when it can be made without opening the conversation.
  final Json? field;

  /// The conversation that asks, which may be a subagent of the one shown.
  final String session;
  final String text;
}

class Conversation {
  Conversation(Json own)
    : id = own['id'] as String,
      title = own['title'] as String? ?? '',
      project = own['projectID'] as String? ?? '',
      directory = own['directory'] as String? ?? '',
      chat = own['chat'] == true,
      passing = own['passing'] == true,
      model = own['model'] as Json?,
      updated = (own['updated'] as num? ?? 0).toInt(),
      idle = (own['idle'] as num?)?.toInt(),
      revert = own['revert'] as String?,
      running = own['running'] == true,
      failed = own['failed'] == true,
      missions = [for (final item in own['missions'] as List? ?? const []) Conversation(item as Json)],
      unread = own['unread'] == true,
      preview = (own['preview'] as Json?)?['text'] as String? ?? '',
      error = (own['preview'] as Json?)?['error'] as String?,
      waiting = [for (final item in own['waiting'] as List? ?? []) Waiting(item as Json)] {
    missions.removeWhere((child) => child.project != project || child.directory != directory);
    final descendants = own['descendants'] as List?;
    if (descendants == null || descendants.isEmpty) return;
    final byParent = <String, List<Conversation>>{};
    for (final item in descendants.cast<Json>()) {
      final child = Conversation(item);
      if (child.project != project || child.directory != directory) continue;
      byParent.putIfAbsent(item['parentID'] as String, () => []).add(child);
    }
    final pending = [...missions];
    while (pending.isNotEmpty) {
      final parent = pending.removeLast();
      final children = byParent.remove(parent.id);
      if (children == null) continue;
      parent.missions.addAll(children);
      pending.addAll(children);
    }
  }
  final String id, title, project, directory, preview;
  final String? error;

  /// The message it went back to: the ones from there on are taken back.
  final String? revert;

  /// Whether it has no project.
  final bool chat;

  /// Whether it is erased once it is closed.
  final bool passing;
  final Json? model;
  final int updated;
  final int? idle;
  final bool running, unread;
  final bool failed;
  final List<Conversation> missions;
  bool get familyRunning => running || missions.any((mission) => mission.familyRunning);
  final List<Waiting> waiting;
}

class Project {
  Project(Json own)
    : id = own['id'] as String,
      directory = own['canonical'] as String,
      name = own['name'] as String? ?? (own['canonical'] as String).split('/').last;
  final String id, directory, name;
}

/// What an agent left the user to decide, which holds nothing back.
class Point {
  Point(Json own)
    : id = own['id'] as String,
      session = own['sessionID'] as String,
      title = own['title'] as String? ?? '',
      question = own['question'] as String,
      context = own['context'] as String? ?? '',
      options = List<String>.from(own['options'] as List? ?? const <dynamic>[]),
      created = own['created'] as int? ?? 0,
      _later = own['later'] == true,
      until = own['until'] as int?;
  final String id, session, title, question, context;
  final List<String> options;
  final int created;
  final bool _later;

  /// When one put aside comes back.
  final int? until;
  bool get later => _later && (until == null || DateTime.now().millisecondsSinceEpoch < until!);
}

/// What this phone keeps for itself.
abstract class Shelf {
  Future<String?> read(String name);
  Future<void> write(String name, String text);
}

enum Line { connecting, open, lost }

/// What the Mac has, kept up to date while the app is on the screen.
class Desk extends ChangeNotifier {
  Desk(this.mac, this.onForgotten, [this.shelf]) {
    unawaited(_recall());
  }
  final Shelf? shelf;
  final Mac mac;
  final VoidCallback onForgotten;

  List<Conversation> conversations = [];

  /// The chats that are not kept. No list shows them.
  List<Conversation> _passing = [];
  List<Project> projects = [];
  List<Point> points = [];

  /// The answers chosen and not sent yet, by point. They outlive the page of their conversation
  /// and the app.
  final prepared = <String, String>{};

  /// Keeps an answer, or takes it back.
  void prepare(String id, String? text) {
    text == null ? prepared.remove(id) : prepared[id] = text;
    _prepared();
  }

  void _prepared() => unawaited(shelf?.write(answers, jsonEncode(prepared)));

  /// The conversations kept at the top of the menu, on this phone.
  final pins = <String>[];
  bool loaded = false;
  Line line = Line.connecting;

  final _touched = StreamController<String>.broadcast();

  /// The conversations something happened in. An empty name stands for all of them.
  Stream<String> get touched => _touched.stream;

  StreamSubscription<Json>? _events;
  Timer? _again, _soon, _morning;
  int _failed = 0;
  bool _shown = false, _loading = false, _stale = false, _over = false;

  Conversation? conversation(String id) {
    final pending = [...conversations, ..._passing];
    while (pending.isNotEmpty) {
      final own = pending.removeLast();
      if (own.id == id) return own;
      pending.addAll(own.missions);
    }
    return null;
  }

  Project? project(String id) => projects.where((own) => own.id == id).firstOrNull;

  static const pinned = 'pins', chosen = 'choices', answers = 'answers';

  Future<void> _recall() async {
    final text = await shelf?.read(pinned);
    final own = await shelf?.read(chosen);
    final left = await shelf?.read(answers);
    if (_over) return;
    if (left != null) {
      for (final MapEntry(key: id, value: text) in (jsonDecode(left) as Json).entries) {
        prepared.putIfAbsent(id, () => text as String);
      }
      _settled();
    }
    if (text != null) pins.addAll(List<String>.from(jsonDecode(text) as List));
    if (own != null) _choices.addAll(jsonDecode(own) as Json);
    Voice.rate = choice<num>('rate')?.toDouble() ?? 1;
    notifyListeners();
  }

  /// What the user chose in the settings of this phone.
  final _choices = <String, dynamic>{};
  T? choice<T>(String name) => _choices[name] as T?;

  void choose(String name, Object? own) {
    own == null ? _choices.remove(name) : _choices[name] = own;
    notifyListeners();
    unawaited(shelf?.write(chosen, jsonEncode(_choices)));
    if (name == 'followed') unawaited(_live());
    if (name == 'rate') Voice.rate = choice<num>('rate')?.toDouble() ?? 1;
  }

  /// The kinds of notifications the user does not want.
  List<String> get muted => List<String>.from(choice<List<dynamic>>('muted') ?? const <dynamic>[]);

  /// Shows the work this phone asked for on its lock screen.
  late final lock = mac.demo ? null : Lock(mac);
  final _pendingFollow = <String>{};

  /// Has the lock screen follow a conversation until it is done.
  Future<void> follow(String sid) async {
    if (_loading) {
      _pendingFollow.add(sid);
      return;
    }
    final own = conversation(sid);
    if (own == null || own.passing || !own.running || choice<bool>('followed') == false) return;
    await lock?.start(own.id, own.title, project(own.project)?.name ?? '');
  }

  Future<void> _live() async => lock?.update([if (choice<bool>('followed') != false) ...conversations]);

  void pin(String id) {
    if (!pins.remove(id)) pins.add(id);
    notifyListeners();
    unawaited(shelf?.write(pinned, jsonEncode(pins)));
  }

  /// How many things wait for the user.
  int get asks =>
      conversations.where((own) => own.waiting.isNotEmpty).length + points.where((own) => !own.later).length;

  void show() {
    if (_shown) return;
    _shown = true;
    _failed = 0;
    mac.again();
    _connect();
  }

  /// iOS cuts the connections of an app that is not on the screen.
  void hide() {
    _shown = false;
    _events?.cancel();
    _again?.cancel();
    _soon?.cancel();
    _soon = null;
    _morning?.cancel();
  }

  void _connect() {
    _again?.cancel();
    _events?.cancel();
    if (!_shown || _over) return;
    _events = mac.follow().listen(_happened, onError: _lost, onDone: () => _lost(null));
  }

  void retry() {
    _failed = 0;
    if (line == Line.lost) line = Line.connecting;
    notifyListeners();
    _connect();
  }

  void _lost(Object? error) {
    if (error is Refused && error.forgotten) return onForgotten();
    if (!_shown || _over) return;
    _failed += 1;
    // The first cut is often a network that changes.
    if (_failed > 1 || !loaded) line = Line.lost;
    notifyListeners();
    _again?.cancel();
    _again = Timer(Duration(seconds: min(1 << min(_failed - 1, 4), 15)), _connect);
  }

  void _happened(Json event) {
    final kind = event['type'] as String? ?? '';
    if (kind == 'server.connected') {
      lock?.reconnected();
      _failed = 0;
      line = Line.open;
      refresh();
      _touched.add('');
      return;
    }
    final said = event['data'];
    final sid = said is Json ? said['sessionID'] : null;
    if (sid is String) _touched.add(sid);
    if (kind.contains('.delta')) return;
    _soon ??= Timer(const Duration(milliseconds: 500), () {
      _soon = null;
      refresh();
    });
  }

  /// Forgets the answers of points that are gone.
  void _settled() {
    if (!loaded) return;
    final known = {for (final own in points) own.id};
    final before = prepared.length;
    prepared.removeWhere((id, _) => !known.contains(id));
    if (prepared.length != before) _prepared();
  }

  /// What was put aside comes back by itself while the app is open.
  void _wake() {
    _morning?.cancel();
    final next = [
      for (final own in points)
        if (own.later) ?own.until,
    ].fold<int?>(null, (first, at) => first == null ? at : min(first, at));
    if (next == null || !_shown) return;
    final wait = Duration(milliseconds: next - DateTime.now().millisecondsSinceEpoch + 50);
    _morning = Timer(wait, () {
      if (_over) return;
      notifyListeners();
      _wake();
    });
  }

  Future<void> refresh() async {
    if (_loading) {
      _stale = true;
      return;
    }
    _loading = true;
    try {
      final said = await mac.ask('GET', '/api/experimental/phone/home') as Json;
      final own = said['data'] as Json;
      final all = [for (final item in own['sessions'] as List) Conversation(item as Json)];
      conversations = [...all.where((own) => !own.passing)];
      _passing = [...all.where((own) => own.passing)];
      projects = [for (final item in own['projects'] as List) Project(item as Json)];
      points = [for (final item in own['points'] as List? ?? const <dynamic>[]) Point(item as Json)];
      loaded = true;
      _wake();
      _settled();
      mac.learn(own['relay'] as String?);
      if (!_over) notifyListeners();
      unawaited(_live());
    } on Refused catch (error) {
      if (error.forgotten) onForgotten();
    } on Unreachable {
      // The events say so too, and try again.
    } finally {
      _loading = false;
    }
    if (_stale && !_over) {
      _stale = false;
      await refresh();
    }
    if (!_over && !_loading && _pendingFollow.isNotEmpty) {
      final pending = _pendingFollow.toList();
      _pendingFollow.clear();
      for (final sid in pending) {
        await follow(sid);
      }
    }
  }

  Future<List<Json>> messages(String sid) async {
    final said = await mac.ask('GET', '/api/session/$sid/message?order=desc&limit=80') as Json;
    return (said['data'] as List).cast<Json>().reversed.toList();
  }

  Future<List<Json>> asked(Waiting own) async {
    final kind = own.permission ? 'permission' : 'form';
    final said = await mac.ask('GET', '/api/session/${own.session}/$kind') as Json;
    return (said['data'] as List).cast<Json>();
  }

  /// A folder of its own for a chat without a project.
  Future<String> scratch({bool passing = false}) async {
    final what = passing ? '?passing=true' : '';
    final said = await mac.ask('POST', '/api/experimental/location/scratch$what', <String, dynamic>{});
    return (said as Json)['directory'] as String;
  }

  static String _project(String id, String what) =>
      '/api/experimental/phone/project/${Uri.encodeComponent(id)}/$what';

  /// What a folder of a project holds, or the text of a file.
  Future<Json> files(String project, String path) async {
    final at = _project(project, 'files?path=${Uri.encodeQueryComponent(path)}');
    return (await mac.ask('GET', at) as Json)['data'] as Json;
  }

  /// Whether a project has a history, and the branch it is on.
  Future<Json> branch(String project) async =>
      (await mac.ask('GET', _project(project, 'branch')) as Json)['data'] as Json;

  /// A copy of a project, to work apart.
  Future<String> copy(String project) async =>
      (await mac.ask('POST', _project(project, 'copy'), <String, dynamic>{}) as Json)['directory'] as String;

  /// Has a conversation ask before every action.
  Future<void> guard(String sid) =>
      mac.ask('POST', '/api/experimental/phone/session/$sid/guard', <String, dynamic>{});

  Future<void> rehome(String sid, String project) async {
    await mac.ask('POST', '/api/experimental/phone/session/$sid/project', {'projectID': project});
    await refresh();
  }

  /// The files its last work changed.
  Future<List<Json>> changes(String sid) async {
    final said = await mac.ask('GET', '/api/session/$sid/diff?context=3') as Json;
    return (said['data'] as List).cast<Json>();
  }

  /// Goes back to a message, with the files as they were before it.
  Future<void> takeBack(String sid, String message) async {
    await mac.ask('POST', '/api/session/$sid/revert/stage', {'messageID': message, 'files': true});
    await refresh();
  }

  Future<void> giveBack(String sid) async {
    await mac.ask('DELETE', '/api/session/$sid/revert');
    await refresh();
  }

  /// The models the Mac has told, for their names.
  List<Json> known = const [];

  Future<void> learn(String? directory) async {
    try {
      await models(directory);
    } on Exception {
      // Their ids stand for their names.
    }
  }

  Future<List<Json>> models(String? directory) async {
    final at = directory == null ? '' : '?location%5Bdirectory%5D=${Uri.encodeQueryComponent(directory)}';
    final said = await mac.ask('GET', '/api/model$at') as Json;
    known = (said['data'] as List).cast<Json>().where((own) => own['enabled'] != false).toList();
    if (!_over) notifyListeners();
    return known;
  }

  /// From its next message on.
  Future<void> model(String sid, Json model) => mac.ask('POST', '/api/session/$sid/model', {'model': model});

  /// The messages the agent has not read yet.
  Future<List<Json>> pending(String sid) async {
    final said = await mac.ask('GET', '/api/session/$sid/inbox') as Json;
    return (said['data'] as List).cast<Json>().where((own) => own['type'] == 'user').toList();
  }

  Future<void> withdraw(String sid, String id) => mac.ask('DELETE', '/api/session/$sid/inbox/$id');

  Future<void> steer(String sid, String id) =>
      mac.ask('PATCH', '/api/session/$sid/inbox/$id', {'delivery': 'steer'});

  Future<String> aside(String sid, String question) async {
    final reply =
        await mac.ask('POST', '/api/experimental/phone/session/$sid/btw', {'question': question}) as Json;
    return (reply['data'] as Json)['text'] as String;
  }

  Future<void> rename(String sid, String title) => _tidy(sid, {'title': title});
  Future<void> archive(String sid, bool away) => _tidy(sid, {'archived': away});

  Future<void> _tidy(String sid, Json change) async {
    await mac.ask('PATCH', '/api/experimental/phone/session/$sid', change);
    await refresh();
  }

  Future<void> remove(String sid) async {
    await mac.ask('DELETE', '/api/session/$sid');
    if (pins.contains(sid)) pin(sid);
    await refresh();
  }

  /// Erases a chat that is not kept. The Mac does so by itself later, if it cannot be asked now.
  Future<void> forget(String sid) async {
    try {
      await mac.ask('DELETE', '/api/session/$sid');
    } on Exception {
      return;
    }
    if (!_over) await refresh();
  }

  /// The rules, the servers and the skills of the Mac.
  Future<Json> setup() async =>
      (await mac.ask('GET', '/api/experimental/phone/setup') as Json)['data'] as Json;

  /// How much of each subscription is used.
  Future<List<Json>> limits() async {
    final said = await mac.ask('GET', '/api/experimental/limits?age=600') as Json;
    return (said['data'] as List).cast<Json>();
  }

  /// What was used in the last days.
  Future<Json> spent(int days) async =>
      (await mac.ask('GET', '/api/experimental/spent?days=$days') as Json)['data'] as Json;

  Future<void> settle(Point point, String? answer) async {
    final path = '/api/experimental/point/${point.id}';
    await (answer == null ? mac.ask('DELETE', path) : mac.ask('POST', '$path/answer', {'text': answer}));
    await refresh();
  }

  /// Puts a point aside until the next morning, or brings it back.
  Future<void> postpone(Point point, bool later) async {
    await mac.ask('PUT', '/api/experimental/point/${point.id}', {'later': later});
    if (later) prepare(point.id, null);
    await refresh();
  }

  /// What a conversation left to decide, the newest first and what is kept for later last.
  List<Point> pointsOf(String session) {
    final own = points.where((own) => own.session == session);
    return [...own.where((own) => !own.later), ...own.where((own) => own.later)];
  }

  /// Answers several points of one conversation with a single message.
  Future<void> settleAll(Map<Point, String> answers) async {
    await mac.ask('POST', '/api/experimental/point', {
      'answers': [
        for (final MapEntry(key: point, value: text) in answers.entries) {'id': point.id, 'text': text},
      ],
    });
    for (final own in answers.keys) {
      prepare(own.id, null);
    }
    await refresh();
  }

  Future<String> start(String id, String directory, Json? model) async {
    final said = await mac.ask('POST', '/api/session', {
      'id': id,
      'location': {'directory': directory},
      'model': ?model,
    });
    return ((said as Json)['data'] as Json)['id'] as String;
  }

  Future<void> send(String sid, String id, String text, List<File> images, {bool queue = false}) async {
    final files = <Json>[];
    for (final image in images) {
      final kind = image.path.toLowerCase().endsWith('.png') ? 'png' : 'jpeg';
      final bytes = base64Encode(await image.readAsBytes());
      files.add({'uri': 'data:image/$kind;base64,$bytes', 'name': image.path.split('/').last});
    }
    await mac.ask('POST', '/api/session/$sid/prompt', {
      if (queue) 'delivery': 'queue',
      'id': id,
      'text': text,
      if (files.isNotEmpty) 'files': files,
    });
  }

  Future<void> stop(String sid) => mac.ask('POST', '/api/session/$sid/interrupt', <String, dynamic>{});

  Future<void> seen(Conversation own) async {
    final idle = own.idle;
    if (!own.unread || idle == null) return;
    await mac.ask('POST', '/api/session/${own.id}/view', {'idle': idle});
  }

  Future<void> decide(Json request, String decision, [String? why]) => mac.ask(
    'POST',
    '/api/session/${request['sessionID']}/permission/${request['id']}/reply',
    {'decision': decision, 'message': ?why},
  );

  Future<void> answer(Json form, Json answer) =>
      mac.ask('POST', '/api/session/${form['sessionID']}/form/${form['id']}/reply', {'answer': answer});

  static final _random = Random.secure();

  /// A name for something new, so that sending it again does not make another one.
  static String name(String kind) {
    final parts = [for (var i = 0; i < 16; i++) _random.nextInt(256)];
    return '${kind}_${parts.map((own) => own.toRadixString(16).padLeft(2, '0')).join()}';
  }

  @override
  void dispose() {
    _over = true;
    hide();
    _touched.close();
    mac.close();
    super.dispose();
  }
}
