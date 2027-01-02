import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

import 'demo.dart';
import 'desk.dart';
import 'home.dart';
import 'look.dart';
import 'mac.dart';
import 'pair.dart';
import 'words.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SystemChrome.setPreferredOrientations([DeviceOrientation.portraitUp]);
  runApp(const ArcCode());
}

class ArcCode extends StatefulWidget {
  const ArcCode({super.key});
  @override
  State<ArcCode> createState() => _ArcCodeState();
}

/// Kept beside the way to the Mac, and forgotten with it.
class _Kept implements Shelf {
  const _Kept(this._safe);
  final FlutterSecureStorage _safe;

  @override
  Future<String?> read(String name) async {
    try {
      return await _safe.read(key: name);
    } on PlatformException {
      return null;
    }
  }

  @override
  Future<void> write(String name, String text) => _safe.write(key: name, value: text);
}

class _ArcCodeState extends State<ArcCode> {
  static const _slot = 'mac';
  // Stays on this phone: a copy of it restored elsewhere has to be paired again.
  static const _safe = FlutterSecureStorage(
    iOptions: IOSOptions(accessibility: KeychainAccessibility.first_unlock_this_device),
  );
  final _pages = GlobalKey<NavigatorState>();
  late final AppLifecycleListener _life;
  Desk? _desk;
  bool _ready = false;

  @override
  void initState() {
    super.initState();
    _life = AppLifecycleListener(onShow: () => _desk?.show(), onHide: () => _desk?.hide());
    _restore();
  }

  Future<void> _restore() async {
    String? text;
    try {
      text = await _safe.read(key: _slot);
    } on PlatformException {
      // What cannot be read is asked again with a new code.
    }
    final address = text == null ? null : Address.read(text, 'token');
    if (address != null) _open(RealMac(address, _keep));
    setState(() => _ready = true);
  }

  void _open(Mac mac) {
    _desk?.dispose();
    _desk = Desk(mac, _forgotten, mac.demo ? null : const _Kept(_safe))..show();
  }

  void _forgotten() {
    _leave();
    final context = _pages.currentContext;
    if (context != null) {
      tell(context, tr('This phone was removed from your Mac.', 'Cet iPhone a été retiré de votre Mac.'));
    }
  }

  Future<void> _keep(Address address) => _safe.write(key: _slot, value: address.write());

  Future<void> _paired(Address address) async {
    await _keep(address);
    setState(() => _open(RealMac(address, _keep)));
  }

  void _leave() {
    final desk = _desk;
    if (desk == null) return;
    desk.lock?.clear();
    if (!desk.mac.demo) {
      _safe.delete(key: _slot);
      _safe.delete(key: Desk.chosen);
      _safe.delete(key: Desk.pinned);
      _safe.delete(key: Desk.answers);
    }
    _pages.currentState?.popUntil((page) => page.isFirst);
    setState(() => _desk = null);
    WidgetsBinding.instance.addPostFrameCallback((_) => desk.dispose());
  }

  @override
  void dispose() {
    _life.dispose();
    _desk?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final desk = _desk;
    return ListenableBuilder(listenable: Listenable.merge([?desk]), builder: (context, _) => _app(desk));
  }

  ThemeMode _theme(Desk? desk) => switch (desk?.choice<String>('look')) {
    'light' => ThemeMode.light,
    'dark' => ThemeMode.dark,
    _ => ThemeMode.system,
  };

  Widget _app(Desk? desk) {
    return MaterialApp(
      title: 'ArcCode',
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      supportedLocales: const [Locale('en'), Locale('fr')],
      navigatorKey: _pages,
      debugShowCheckedModeBanner: false,
      theme: Look.theme(Brightness.light),
      themeMode: _theme(desk),
      darkTheme: Look.theme(Brightness.dark),
      home: !_ready
          ? const Scaffold()
          : desk == null
          ? PairPage(onPaired: _paired, onDemo: () => setState(() => _open(DemoMac())))
          : HomePage(desk: desk, onLeave: _leave),
    );
  }
}
