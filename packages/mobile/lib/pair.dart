import 'package:device_info_plus/device_info_plus.dart';
import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:mobile_scanner/mobile_scanner.dart' hide Address;

import 'look.dart';
import 'mac.dart';
import 'words.dart';

/// Shows the camera to read the code on the screen of the Mac.
class PairPage extends StatefulWidget {
  const PairPage({super.key, required this.onPaired, required this.onDemo});
  final Future<void> Function(Address) onPaired;
  final VoidCallback onDemo;
  @override
  State<PairPage> createState() => _PairPageState();
}

class _PairPageState extends State<PairPage> {
  final _camera = MobileScannerController(formats: const [BarcodeFormat.qrCode]);
  bool _busy = false;
  String? _wrong, _last;

  Future<void> _read(BarcodeCapture found) async {
    final text = found.barcodes.map((own) => own.rawValue).nonNulls.firstOrNull;
    if (_busy || text == null || text == _last) return;
    _last = text;
    final code = Address.read(text, 'code');
    if (code == null) {
      setState(() => _wrong = tr('This code is not from ArcCode.', 'Ce code ne vient pas d’ArcCode.'));
      return;
    }
    HapticFeedback.mediumImpact();
    setState(() {
      _busy = true;
      _wrong = null;
    });
    String? wrong;
    try {
      final device = await DeviceInfoPlugin().deviceInfo;
      final phone = switch (device) {
        IosDeviceInfo() => device.modelName,
        AndroidDeviceInfo() => device.model,
        _ => 'Phone',
      };
      await widget.onPaired(await RealMac.pair(code, phone));
    } on Refused catch (error) {
      wrong = error.forgotten
          ? tr(
              'This code expired. Show a new one on the Mac.',
              'Ce code a expiré. Affichez-en un nouveau sur le Mac.',
            )
          : error.message;
    } on Unreachable {
      // Showing the same code again must work once the network is right.
      _last = null;
      wrong = tr(
        'Your Mac does not answer. Check that both are on the same Wi-Fi, and that ArcCode may use the local network in the iPhone settings.',
        'Votre Mac ne répond pas. Vérifiez que les deux sont sur le même Wi-Fi, et qu’ArcCode a accès au réseau local dans les réglages de l’iPhone.',
      );
    }
    if (mounted) {
      setState(() {
        _busy = false;
        _wrong = wrong;
      });
    }
  }

  @override
  void dispose() {
    _camera.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => AnnotatedRegion(
    value: SystemUiOverlayStyle.light,
    child: Scaffold(
      backgroundColor: const Color(0xFF17181A),
      body: DefaultTextStyle.merge(
        style: const TextStyle(color: Colors.white),
        textAlign: TextAlign.center,
        child: Stack(
          fit: StackFit.expand,
          children: [
            MobileScanner(
              controller: _camera,
              onDetect: _read,
              errorBuilder: (_, _) => const SizedBox(),
              placeholderBuilder: (_) => const SizedBox(),
            ),
            const DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  stops: [0, .34, .66, 1],
                  colors: [Color(0xD917181A), Color(0x3317181A), Color(0x3317181A), Color(0xE617181A)],
                ),
              ),
            ),
            SafeArea(
              minimum: const EdgeInsets.fromLTRB(28, 28, 28, 20),
              child: Column(
                children: [
                  Text(
                    tr('Connect your Mac', 'Reliez votre Mac'),
                    style: const TextStyle(fontSize: 28, height: 1.2, fontWeight: FontWeight.w700),
                  ),
                  const SizedBox(height: 10),
                  Text(
                    tr(
                      'On the Mac, open ArcCode, then Settings › iPhone, and point at the code.',
                      'Sur le Mac, ouvrez ArcCode, puis Réglages › iPhone, et visez le code.',
                    ),
                  ),
                  Expanded(
                    child: Center(
                      child: _busy
                          ? const CupertinoActivityIndicator(color: Colors.white, radius: 16)
                          : ValueListenableBuilder(
                              valueListenable: _camera,
                              builder: (_, state, _) =>
                                  state.error?.errorCode == MobileScannerErrorCode.permissionDenied
                                  ? Text(
                                      tr(
                                        'ArcCode may not use the camera. Allow it in the iPhone settings.',
                                        'ArcCode n’a pas accès à la caméra. Autorisez-la dans les réglages de l’iPhone.',
                                      ),
                                    )
                                  : const CustomPaint(painter: _Corners(), size: Size.square(270)),
                            ),
                    ),
                  ),
                  Text(
                    _wrong ??
                        tr(
                          'Same Wi-Fi network as the Mac. What the two say is encrypted between them.',
                          'Même réseau Wi-Fi que le Mac. Vos échanges sont chiffrés entre les deux appareils.',
                        ),
                    style: const TextStyle(fontSize: 15),
                  ),
                  const SizedBox(height: 18),
                  Press(
                    onTap: _busy ? null : widget.onDemo,
                    child: Container(
                      height: 52,
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: const Color(0x40FFFFFF),
                        borderRadius: BorderRadius.circular(26),
                      ),
                      child: Text(
                        tr('Try without a Mac', 'Essayer sans Mac'),
                        style: const TextStyle(fontWeight: FontWeight.w600),
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    ),
  );
}

class _Corners extends CustomPainter {
  const _Corners();
  @override
  void paint(Canvas canvas, Size size) {
    final pen = Paint()
      ..color = Colors.white
      ..style = PaintingStyle.stroke
      ..strokeWidth = 4
      ..strokeCap = StrokeCap.round;
    const long = 46.0, round = Radius.circular(22);
    final corner = Path()
      ..moveTo(0, long)
      ..lineTo(0, 22)
      ..arcToPoint(const Offset(22, 0), radius: round)
      ..lineTo(long, 0);
    for (var turn = 0; turn < 4; turn++) {
      canvas.drawPath(corner, pen);
      canvas
        ..translate(size.width, 0)
        ..rotate(1.5707963267948966);
    }
  }

  @override
  bool shouldRepaint(_Corners old) => false;
}
