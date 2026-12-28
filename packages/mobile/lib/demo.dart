import 'dart:async';

import 'mac.dart';
import 'words.dart';

/// A Mac that does not exist, to try the app and to show it.
class DemoMac extends Mac {
  final _events = StreamController<Json>.broadcast();
  final _timers = <Timer>[];
  late final List<Json> _sessions;
  final _messages = <String, List<Json>>{};
  final _asked = <String, Json>{};
  var _count = 0;

  static const _shop = 'shop', _app = 'app';

  @override
  String get name => 'MacBook Pro';
  @override
  bool get demo => true;

  int _before(int minutes) => DateTime.now().subtract(Duration(minutes: minutes)).millisecondsSinceEpoch;
  String _id(String kind) => '${kind}_demo${_count++}';

  Json _session(String id, String project, String title, int minutes, {String? last, bool unread = false}) =>
      {
        'id': id,
        'title': title,
        'projectID': project,
        'directory': '/demo/$project',
        'updated': _before(minutes),
        'idle': _before(minutes),
        'running': false,
        'unread': unread,
        'waiting': <Json>[],
        'preview': {'text': last ?? '', 'error': null},
      };

  Json _user(String text) => {'id': _id('msg'), 'type': 'user', 'text': text};
  Json _said(List<Json> content) => {'id': _id('msg'), 'type': 'assistant', 'content': content};
  Json _text(String text) => {'type': 'text', 'text': text};
  Json _tool(String name, Json input, [String status = 'completed']) => {
    'type': 'tool',
    'id': _id('call'),
    'name': name,
    'state': {'status': status, 'input': input},
  };

  DemoMac() {
    final faster = tr(
      'The page now opens in 0.4 s instead of 1.9 s.',
      'La page s’ouvre maintenant en 0,4 s au lieu de 1,9 s.',
    );
    final cards = tr('The three cards are in place.', 'Les trois cartes sont en place.');
    _sessions = [
      _session('pay', _shop, tr('Pay in three parts', 'Paiement en trois fois'), 4),
      _session('evening', _app, tr('Evening reminders', 'Notifications du soir'), 12),
      _session(
        'cart',
        _shop,
        tr('Faster cart page', 'Page panier plus rapide'),
        32,
        last: faster,
        unread: true,
      ),
      _session('welcome', _app, tr('Welcome screen', 'Écran d’accueil'), 70, last: cards, unread: true),
    ];
    final migrate = _tool('shell', {
      'command': 'npm run migrate -- --env staging',
      'description': tr(
        'To add the two columns to the trial database.',
        'Pour ajouter les deux colonnes dans la base d’essai.',
      ),
    }, 'running');
    _messages['pay'] = [
      _user(
        tr(
          'Let people pay in three parts, from €100.',
          'Ajoute le paiement en trois fois, à partir de 100 €.',
        ),
      ),
      _said([
        _tool('read', {'path': 'checkout.ts'}),
        _tool('edit', {'path': 'schedule.ts'}),
        _text(
          tr(
            'The dates and amounts are computed. Two columns are still missing in the trial database.',
            'Le calcul des échéances est prêt. Il reste à ajouter deux colonnes dans la base d’essai.',
          ),
        ),
        migrate,
      ]),
    ];
    _wait('pay', {
      'id': 'per_demo',
      'sessionID': 'pay',
      'action': 'shell',
      'resources': ['npm run migrate -- --env staging'],
      'metadata': {'command': 'npm run migrate -- --env staging'},
      'source': {'type': 'tool', 'id': migrate['id']},
    }, true);
    _messages['evening'] = [
      _user(tr('Add a reminder in the evening.', 'Ajoute un rappel le soir.')),
      _said([
        _tool('edit', {'path': 'reminders.dart'}),
        _text(
          tr(
            'The reminder works. I still need the usual hour, which everyone can change later.',
            'Le rappel fonctionne. Il me manque l’heure d’envoi par défaut, que chacun pourra changer ensuite.',
          ),
        ),
      ]),
    ];
    Json option(String label, String about) => {'value': label, 'label': label, 'description': about};
    _wait('evening', {
      'id': 'frm_demo',
      'sessionID': 'evening',
      'fields': [
        {
          'key': 'hour',
          'type': 'string',
          'description': tr(
            'When should the reminder be sent?',
            'À quelle heure envoyer le rappel par défaut ?',
          ),
          'custom': true,
          'options': [
            option(tr('6 pm', '18 h'), tr('Before dinner', 'Avant le dîner')),
            option(
              tr('8 pm (recommended)', '20 h (recommandé)'),
              tr('Once the day is over', 'Quand la journée est finie'),
            ),
            option(tr('No reminder', 'Pas de rappel'), tr('Everyone turns it on', 'Chacun l’active')),
          ],
        },
      ],
    }, false);
    _messages['cart'] = [
      _user(tr('The cart page is slow. Find out why.', 'La page panier est lente. Trouve pourquoi.')),
      _said([
        _tool('read', {'path': 'cart.ts'}),
        _tool('read', {'path': 'images.ts'}),
        _tool('edit', {'path': 'images.ts'}),
        _tool('shell', {'command': 'npm test', 'description': tr('Run the tests', 'Lance les tests')}),
        _text(
          '$faster\n\n- ${tr('Pictures load **when they are seen**.', 'Les images se chargent **quand on les voit**.')}'
          '\n- ${tr('The 42 tests pass.', 'Les 42 tests passent.')}',
        ),
      ]),
    ];
    _messages['welcome'] = [
      _user(tr('Draw the welcome screen.', 'Dessine l’écran d’accueil.')),
      _said([_text(cards)]),
    ];
  }

  Json _of(String id) =>
      _sessions.firstWhere((own) => own['id'] == id, orElse: () => throw Refused(404, 'Not found'));

  void _wait(String id, Json asked, bool permission) {
    _asked[id] = asked;
    _of(id)
      ..['running'] = true
      ..['waiting'] = [
        {'kind': permission ? 'permission' : 'form', 'sessionID': id, 'text': ''},
      ];
  }

  void _tell(String id) {
    if (!_events.isClosed) {
      _events.add({
        'type': 'session.updated',
        'data': {'sessionID': id},
      });
    }
  }

  /// Answers a few words at a time, as a model does.
  void _reply(String id, String text) {
    final own = _of(id)
      ..['running'] = true
      ..['updated'] = _before(0);
    final part = _text('');
    final words = text.split(' ');
    var at = 0;
    _messages.putIfAbsent(id, () => []).add(_said([part]));
    _tell(id);
    _timers.add(
      Timer.periodic(const Duration(milliseconds: 90), (timer) {
        if (own['running'] != true || at == words.length) {
          timer.cancel();
          own
            ..['running'] = false
            ..['preview'] = {'text': part['text'], 'error': null};
        } else {
          part['text'] = '${part['text']}${at == 0 ? '' : ' '}${words[at++]}';
        }
        _tell(id);
      }),
    );
  }

  @override
  Stream<Json> follow() async* {
    yield {'type': 'server.connected'};
    yield* _events.stream;
  }

  @override
  Future<dynamic> ask(String method, String path, [Object? body]) async {
    final parts = Uri.parse(path).pathSegments;
    final said = body is Json ? body : const <String, dynamic>{};
    final id = parts.length > 2 ? parts[2] : '';
    switch ((method, parts)) {
      case ('GET', [_, 'experimental', 'phone', 'home']):
        _sessions.sort((a, b) => (b['updated'] as int).compareTo(a['updated'] as int));
        return {
          'data': {
            'sessions': _sessions,
            'projects': [
              {'id': _shop, 'canonical': '/demo/$_shop', 'name': tr('Shop', 'Boutique')},
              {'id': _app, 'canonical': '/demo/$_app', 'name': tr('Mobile app', 'App mobile')},
            ],
          },
        };
      case ('GET', [_, 'model', ...]):
        final all = [
          {'id': 'opus', 'providerID': 'anthropic', 'name': 'Opus 5.6'},
          {'id': 'sonnet', 'providerID': 'anthropic', 'name': 'Sonnet 5.6'},
        ];
        return {'data': parts.length > 2 ? all.first : all};
      case ('GET', [_, 'session', _, 'message']):
        return {'data': (_messages[id] ?? []).reversed.toList()};
      case ('GET', [_, 'session', _, 'permission' || 'form']):
        return {
          'data': [?_asked[id]],
        };
      case ('POST', [_, 'session']):
        final made = said['id'] as String;
        final project = ((said['location'] as Json)['directory'] as String).split('/').last;
        _sessions.add(_session(made, project, '', 0));
        return {
          'data': {'id': made},
        };
      case ('POST', [_, 'session', _, 'prompt']):
        final text = said['text'] as String;
        _messages.putIfAbsent(id, () => []).add({..._user(text), 'id': said['id']});
        final own = _of(id);
        if (own['title'] == '') {
          own['title'] = text.length > 40 ? '${text.substring(0, 40)}…' : text;
        }
        _reply(
          id,
          tr(
            'This is a demonstration, so no agent works here. With your own Mac, it would now read your project, make the change and tell you what it did.',
            'Ceci est une démonstration : aucun agent ne travaille ici. Avec votre Mac, il lirait maintenant votre projet, ferait la modification et vous dirait ce qu’il a fait.',
          ),
        );
        return null;
      case ('POST', [_, 'session', _, 'view']):
        _of(id)['unread'] = false;
        _tell(id);
        return null;
      case ('POST', [_, 'session', _, 'interrupt']):
        _of(id)['running'] = false;
        _tell(id);
        return null;
      case ('POST', [_, 'session', _, 'permission' || 'form', _, 'reply']):
        _asked.remove(id);
        _of(id)['waiting'] = <Json>[];
        final refused = said['decision'] == 'reject';
        for (final own in _messages[id]!.expand((own) => own['content'] as List? ?? const <dynamic>[])) {
          final state = (own as Json)['state'];
          if (state is Json && state['status'] == 'running') {
            state['status'] = refused ? 'error' : 'completed';
          }
        }
        _reply(
          id,
          refused
              ? tr('Understood, I leave the database as it is.', 'Entendu, je laisse la base comme elle est.')
              : parts[3] == 'form'
              ? tr(
                  'Noted. The reminder is set, and the tests pass.',
                  'C’est noté. Le rappel est réglé et les tests passent.',
                )
              : tr(
                  'The two columns are there. Paying in three parts now works on the trial shop.',
                  'Les deux colonnes sont en place. Le paiement en trois fois fonctionne sur la boutique d’essai.',
                ),
        );
        return null;
    }
    throw Refused(404, 'Not in the demonstration');
  }

  @override
  void close() {
    for (final timer in _timers) {
      timer.cancel();
    }
    _events.close();
  }
}
