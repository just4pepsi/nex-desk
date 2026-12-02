import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'remote_view_page.dart';
import 'src/rust/api.dart';
import 'src/rust/frb_generated.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  try {
    await RustLib.init();
    await initCore();
  } catch (e) {
    debugPrint('RustLib.init 失败（请确认 nex_ffi.dll 已编译并放到运行目录）: $e');
  }
  runApp(const NexDeskApp());
}

class NexDeskApp extends StatelessWidget {
  const NexDeskApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'NexDesk 远程桌面',
      debugShowCheckedModeBanner: false,
      theme: ThemeData(
        useMaterial3: true,
        colorScheme: ColorScheme.fromSeed(
          seedColor: const Color(0xFF1677FF),
          brightness: Brightness.light,
        ),
        scaffoldBackgroundColor: const Color(0xFFF5F7FA),
        fontFamily: 'Microsoft YaHei',
      ),
      home: const HomePage(),
    );
  }
}

class HomePage extends StatefulWidget {
  const HomePage({super.key});

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  final TextEditingController _targetIdController = TextEditingController();
  final TextEditingController _targetPwdController = TextEditingController();

  String _rawLocalId = '';
  String _localId = '--- --- ---';
  String _tempPassword = '------';
  bool _allowRemote = true;
  bool _showPassword = false;
  bool _connecting = false;
  String? _statusMsg;

  int _selectedNavIndex = 2; // 默认选中：开始协助
  final List<String> _recentConnections = [];

  @override
  void initState() {
    super.initState();
    _loadLocalDevice();
  }

  @override
  void dispose() {
    _targetIdController.dispose();
    _targetPwdController.dispose();
    super.dispose();
  }

  Future<void> _loadLocalDevice() async {
    try {
      final info = await getLocalDeviceInfo();
      setState(() {
        _rawLocalId = info.deviceId;
        _localId = _formatDeviceId(info.deviceId);
        _tempPassword = info.tempPassword;
      });
      if (_allowRemote) {
        await registerDevice(deviceId: _rawLocalId);
      }
    } catch (e) {
      setState(() => _statusMsg = '初始化失败: $e');
    }
  }

  String _formatDeviceId(String raw) {
    final digits = raw.replaceAll(RegExp(r'\s+'), '');
    if (digits.length == 9) {
      return '${digits.substring(0, 3)} ${digits.substring(3, 6)} ${digits.substring(6, 9)}';
    }
    return raw;
  }

  Future<void> _toggleAllowRemote(bool value) async {
    setState(() => _allowRemote = value);
    if (value) {
      try {
        if (_rawLocalId.isNotEmpty) {
          await registerDevice(deviceId: _rawLocalId);
        }
        _showToast('已开启远程协助，设备已上线');
      } catch (e) {
        _showToast('上线失败: $e');
      }
    } else {
      _showToast('已暂停接受远程协助');
    }
  }

  Future<void> _refreshPwd() async {
    try {
      final newPwd = await refreshTempPassword();
      setState(() => _tempPassword = newPwd);
      _showToast('临时验证码已刷新');
    } catch (e) {
      _showToast('刷新失败: $e');
    }
  }

  void _copyAndShare() {
    final text = 'NexDesk 远程协助\n设备ID: $_localId\n临时验证码: $_tempPassword';
    Clipboard.setData(ClipboardData(text: text));
    _showToast('已复制设备ID和临时验证码');
  }

  Future<void> _connect() async {
    final rawId = _targetIdController.text.replaceAll(RegExp(r'\s+'), '');
    final pwd = _targetPwdController.text.trim();

    if (rawId.isEmpty) {
      _showToast('请输入伙伴的设备ID');
      return;
    }

    // 如果未输入密码，弹窗提示输入验证码
    String finalPwd = pwd;
    if (finalPwd.isEmpty) {
      final inputPwd = await _promptPasswordDialog(rawId);
      if (inputPwd == null || inputPwd.isEmpty) return;
      finalPwd = inputPwd;
      _targetPwdController.text = finalPwd;
    }

    setState(() {
      _connecting = true;
      _statusMsg = null;
    });

    try {
      final state = await connectRemote(
        req: ConnectRequest(
          fromDeviceId: _rawLocalId,
          targetDeviceId: rawId,
          password: finalPwd,
        ),
      );
      if (state is ConnectionState_Failed) {
        throw Exception(state.field0);
      }
      if (!mounted) return;
      if (!_recentConnections.contains(rawId)) {
        setState(() {
          _recentConnections.insert(0, rawId);
          if (_recentConnections.length > 6) {
            _recentConnections.removeLast();
          }
        });
      }
      Navigator.of(context).push(
        MaterialPageRoute(
          builder: (_) => RemoteViewPage(targetDeviceId: rawId),
        ),
      );
    } catch (e) {
      setState(() => _statusMsg = '连接失败: $e');
      _showToast('连接失败: $e');
    } finally {
      if (mounted) {
        setState(() => _connecting = false);
      }
    }
  }

  Future<String?> _promptPasswordDialog(String targetId) {
    final controller = TextEditingController();
    return showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('连接设备 ${_formatDeviceId(targetId)}'),
        content: TextField(
          controller: controller,
          autofocus: true,
          obscureText: true,
          decoration: const InputDecoration(
            labelText: '请输入设备验证码',
            border: OutlineInputBorder(),
          ),
          onSubmitted: (v) => Navigator.of(ctx).pop(v.trim()),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(controller.text.trim()),
            child: const Text('连接'),
          ),
        ],
      ),
    );
  }

  void _showToast(String msg) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).clearSnackBars();
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(msg),
        behavior: SnackBarBehavior.floating,
        duration: const Duration(seconds: 2),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final isWide = MediaQuery.of(context).size.width >= 760;

    return Scaffold(
      backgroundColor: const Color(0xFFF5F7FA),
      appBar: isWide
          ? null
          : AppBar(
              backgroundColor: Colors.white,
              elevation: 0,
              surfaceTintColor: Colors.transparent,
              title: Row(
                children: [
                  Container(
                    width: 26,
                    height: 26,
                    decoration: BoxDecoration(
                      color: const Color(0xFF1677FF),
                      borderRadius: BorderRadius.circular(6),
                    ),
                    child: const Icon(Icons.desktop_windows,
                        color: Colors.white, size: 16),
                  ),
                  const SizedBox(width: 8),
                  const Text(
                    'NexDesk 远程',
                    style: TextStyle(
                      fontSize: 16,
                      fontWeight: FontWeight.w600,
                      color: Color(0xFF1F2329),
                    ),
                  ),
                ],
              ),
            ),
      drawer: isWide ? null : Drawer(child: _buildSidebar(isDrawer: true)),
      body: Row(
        children: [
          if (isWide) _buildSidebar(isDrawer: false),
          Expanded(
            child: Container(
              color: const Color(0xFFF5F7FA),
              child: SingleChildScrollView(
                padding: EdgeInsets.symmetric(
                  horizontal: isWide ? 36 : 16,
                  vertical: isWide ? 28 : 16,
                ),
                child: Center(
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 760),
                    child: _buildMainContent(),
                  ),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildSidebar({required bool isDrawer}) {
    return Container(
      width: 220,
      color: Colors.white,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          // 顶部 Logo 区
          Padding(
            padding: EdgeInsets.fromLTRB(20, isDrawer ? 42 : 20, 20, 16),
            child: Row(
              children: [
                Container(
                  width: 28,
                  height: 28,
                  decoration: BoxDecoration(
                    gradient: const LinearGradient(
                      colors: [Color(0xFF1677FF), Color(0xFF4096FF)],
                    ),
                    borderRadius: BorderRadius.circular(7),
                  ),
                  child: const Icon(Icons.desktop_windows,
                      color: Colors.white, size: 17),
                ),
                const SizedBox(width: 10),
                const Text(
                  'NexDesk 远程',
                  style: TextStyle(
                    fontSize: 16,
                    fontWeight: FontWeight.w700,
                    color: Color(0xFF1F2329),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(height: 6),
          _buildNavGroupTitle('我的设备', Icons.devices_outlined),
          _buildNavItem(0, '全部设备', Icons.grid_view_rounded, isDrawer),
          const SizedBox(height: 12),
          _buildNavGroupTitle('远程协助', Icons.handshake_outlined),
          _buildNavItem(2, '开始协助', Icons.cast_connected_rounded, isDrawer),
          _buildNavItem(3, '收藏设备', Icons.star_border_rounded, isDrawer),
          const Spacer(),
          const Divider(height: 1, color: Color(0xFFF0F0F0)),
          _buildNavItem(4, '设置', Icons.settings_outlined, isDrawer),
          const SizedBox(height: 12),
        ],
      ),
    );
  }

  Widget _buildNavGroupTitle(String title, IconData icon) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 6),
      child: Row(
        children: [
          Icon(icon, size: 16, color: const Color(0xFF646A73)),
          const SizedBox(width: 8),
          Text(
            title,
            style: const TextStyle(
              fontSize: 13,
              fontWeight: FontWeight.w500,
              color: Color(0xFF646A73),
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildNavItem(
      int index, String label, IconData icon, bool isDrawer) {
    final selected = _selectedNavIndex == index;
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 2),
      child: InkWell(
        borderRadius: BorderRadius.circular(8),
        onTap: () {
          setState(() => _selectedNavIndex = index);
          if (isDrawer) Navigator.of(context).pop();
        },
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
          decoration: BoxDecoration(
            color: selected ? const Color(0xFFEDF2FA) : Colors.transparent,
            borderRadius: BorderRadius.circular(8),
          ),
          child: Row(
            children: [
              Icon(
                icon,
                size: 18,
                color: selected
                    ? const Color(0xFF1677FF)
                    : const Color(0xFF8F959E),
              ),
              const SizedBox(width: 10),
              Text(
                label,
                style: TextStyle(
                  fontSize: 14,
                  fontWeight: selected ? FontWeight.w600 : FontWeight.w400,
                  color: selected
                      ? const Color(0xFF1F2329)
                      : const Color(0xFF4E5969),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildMainContent() {
    if (_selectedNavIndex != 2) {
      return Container(
        padding: const EdgeInsets.all(40),
        decoration: BoxDecoration(
          color: Colors.white,
          borderRadius: BorderRadius.circular(12),
          border: Border.all(color: const Color(0xFFE5E7EB)),
        ),
        child: const Center(
          child: Text(
            '请在左侧选择「开始协助」进行远程连接',
            style: TextStyle(color: Color(0xFF8F959E), fontSize: 15),
          ),
        ),
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Text(
          '远程协助',
          style: TextStyle(
            fontSize: 22,
            fontWeight: FontWeight.w700,
            color: Color(0xFF1F2329),
          ),
        ),
        const SizedBox(height: 18),
        _buildLocalDeviceCard(),
        const SizedBox(height: 16),
        _buildPartnerConnectCard(),
        if (_statusMsg != null) ...[
          const SizedBox(height: 12),
          Text(
            _statusMsg!,
            style: const TextStyle(color: Color(0xFFD93025), fontSize: 13),
          ),
        ],
      ],
    );
  }

  Widget _buildLocalDeviceCard() {
    return Container(
      decoration: BoxDecoration(
        color: Colors.white,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: const Color(0xFFE5E7EB)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          // 卡片头部
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 16, 20, 14),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                const Text(
                  '本设备',
                  style: TextStyle(
                    fontSize: 16,
                    fontWeight: FontWeight.w600,
                    color: Color(0xFF1F2329),
                  ),
                ),
                Row(
                  children: [
                    const Text(
                      '允许他人远程协助',
                      style: TextStyle(fontSize: 13, color: Color(0xFF4E5969)),
                    ),
                    const SizedBox(width: 8),
                    Switch(
                      value: _allowRemote,
                      activeColor: Colors.white,
                      activeTrackColor: const Color(0xFF1677FF),
                      onChanged: _toggleAllowRemote,
                    ),
                  ],
                ),
              ],
            ),
          ),
          const Divider(height: 1, color: Color(0xFFF0F0F0)),
          // 卡片内容
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 20, 24, 22),
            child: Wrap(
              spacing: 36,
              runSpacing: 18,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                // 本设备ID
                Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const Text(
                      '本设备ID',
                      style: TextStyle(fontSize: 13, color: Color(0xFF8F959E)),
                    ),
                    const SizedBox(height: 8),
                    SelectableText(
                      _localId,
                      style: const TextStyle(
                        fontSize: 28,
                        fontWeight: FontWeight.w700,
                        letterSpacing: 1.2,
                        color: Color(0xFF1F2329),
                      ),
                    ),
                  ],
                ),
                // 临时验证码
                Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const Text(
                      '验证方式：仅使用临时验证码',
                      style: TextStyle(fontSize: 13, color: Color(0xFF8F959E)),
                    ),
                    const SizedBox(height: 8),
                    Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Text(
                          _showPassword ? _tempPassword : '••••••',
                          style: const TextStyle(
                            fontSize: 24,
                            fontWeight: FontWeight.w700,
                            letterSpacing: 2.5,
                            color: Color(0xFF1F2329),
                          ),
                        ),
                        const SizedBox(width: 12),
                        IconButton(
                          tooltip: _showPassword ? '隐藏验证码' : '显示验证码',
                          icon: Icon(
                            _showPassword
                                ? Icons.visibility_outlined
                                : Icons.visibility_off_outlined,
                            size: 20,
                            color: const Color(0xFF646A73),
                          ),
                          onPressed: () =>
                              setState(() => _showPassword = !_showPassword),
                        ),
                        IconButton(
                          tooltip: '刷新验证码',
                          icon: const Icon(
                            Icons.refresh_rounded,
                            size: 20,
                            color: Color(0xFF646A73),
                          ),
                          onPressed: _refreshPwd,
                        ),
                        const SizedBox(width: 8),
                        OutlinedButton(
                          onPressed: _copyAndShare,
                          style: OutlinedButton.styleFrom(
                            foregroundColor: const Color(0xFF1F2329),
                            side: const BorderSide(color: Color(0xFFD0D5DD)),
                            shape: RoundedRectangleBorder(
                              borderRadius: BorderRadius.circular(8),
                            ),
                            padding: const EdgeInsets.symmetric(
                                horizontal: 16, vertical: 10),
                          ),
                          child: const Text('复制并分享'),
                        ),
                      ],
                    ),
                    const SizedBox(height: 4),
                    const Text(
                      '每次远控结束刷新',
                      style: TextStyle(fontSize: 12, color: Color(0xFF8F959E)),
                    ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _buildPartnerConnectCard() {
    return Container(
      decoration: BoxDecoration(
        color: Colors.white,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(color: const Color(0xFFE5E7EB)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          const Padding(
            padding: EdgeInsets.fromLTRB(24, 18, 24, 14),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '远控伙伴设备',
                  style: TextStyle(
                    fontSize: 16,
                    fontWeight: FontWeight.w600,
                    color: Color(0xFF1F2329),
                  ),
                ),
                SizedBox(height: 6),
                Text(
                  '通过其他设备的【设备ID】及【设备验证码】启动远程控制',
                  style: TextStyle(fontSize: 13, color: Color(0xFF8F959E)),
                ),
              ],
            ),
          ),
          const Divider(height: 1, color: Color(0xFFF0F0F0)),
          Padding(
            padding: const EdgeInsets.fromLTRB(24, 20, 24, 22),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const Text(
                  '伙伴的设备ID',
                  style: TextStyle(fontSize: 13, color: Color(0xFF646A73)),
                ),
                const SizedBox(height: 10),
                Row(
                  children: [
                    Expanded(
                      flex: 3,
                      child: SizedBox(
                        height: 42,
                        child: TextField(
                          controller: _targetIdController,
                          keyboardType: TextInputType.number,
                          decoration: InputDecoration(
                            hintText: '请输入设备ID',
                            hintStyle: const TextStyle(
                                color: Color(0xFFBBBFBF), fontSize: 14),
                            contentPadding: const EdgeInsets.symmetric(
                                horizontal: 14, vertical: 0),
                            border: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(8),
                              borderSide:
                                  const BorderSide(color: Color(0xFFD0D5DD)),
                            ),
                            enabledBorder: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(8),
                              borderSide:
                                  const BorderSide(color: Color(0xFFD0D5DD)),
                            ),
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      flex: 2,
                      child: SizedBox(
                        height: 42,
                        child: TextField(
                          controller: _targetPwdController,
                          obscureText: true,
                          decoration: InputDecoration(
                            hintText: '验证码(可选)',
                            hintStyle: const TextStyle(
                                color: Color(0xFFBBBFBF), fontSize: 14),
                            contentPadding: const EdgeInsets.symmetric(
                                horizontal: 14, vertical: 0),
                            border: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(8),
                              borderSide:
                                  const BorderSide(color: Color(0xFFD0D5DD)),
                            ),
                            enabledBorder: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(8),
                              borderSide:
                                  const BorderSide(color: Color(0xFFD0D5DD)),
                            ),
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 12),
                    SizedBox(
                      height: 42,
                      width: 96,
                      child: FilledButton(
                        onPressed: _connecting ? null : _connect,
                        style: FilledButton.styleFrom(
                          backgroundColor: const Color(0xFF1677FF),
                          shape: RoundedRectangleBorder(
                            borderRadius: BorderRadius.circular(8),
                          ),
                        ),
                        child: _connecting
                            ? const SizedBox(
                                width: 18,
                                height: 18,
                                child: CircularProgressIndicator(
                                  strokeWidth: 2,
                                  color: Colors.white,
                                ),
                              )
                            : const Text('连接', style: TextStyle(fontSize: 14)),
                      ),
                    ),
                  ],
                ),
                if (_recentConnections.isNotEmpty) ...[
                  const SizedBox(height: 20),
                  const Divider(height: 1, color: Color(0xFFF0F0F0)),
                  const SizedBox(height: 14),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      const Text(
                        '最近连接',
                        style:
                            TextStyle(fontSize: 13, color: Color(0xFF646A73)),
                      ),
                      TextButton.icon(
                        onPressed: () =>
                            setState(() => _recentConnections.clear()),
                        icon: const Icon(Icons.delete_outline,
                            size: 16, color: Color(0xFF646A73)),
                        label: const Text(
                          '清除记录',
                          style:
                              TextStyle(fontSize: 13, color: Color(0xFF646A73)),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 8),
                  Wrap(
                    spacing: 10,
                    runSpacing: 8,
                    children: _recentConnections.map((id) {
                      return Container(
                        padding: const EdgeInsets.symmetric(
                            horizontal: 10, vertical: 6),
                        decoration: BoxDecoration(
                          color: Colors.white,
                          borderRadius: BorderRadius.circular(6),
                          border: Border.all(color: const Color(0xFFE5E7EB)),
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            const Icon(Icons.star_border_rounded,
                                size: 16, color: Color(0xFFBBBFBF)),
                            const SizedBox(width: 6),
                            GestureDetector(
                              onTap: () => _targetIdController.text = id,
                              child: Text(
                                id,
                                style: const TextStyle(
                                  fontSize: 13,
                                  color: Color(0xFF1F2329),
                                ),
                              ),
                            ),
                            const SizedBox(width: 8),
                            GestureDetector(
                              onTap: () => setState(
                                  () => _recentConnections.remove(id)),
                              child: const Icon(Icons.close,
                                  size: 14, color: Color(0xFF8F959E)),
                            ),
                          ],
                        ),
                      );
                    }).toList(),
                  ),
                ],
              ],
            ),
          ),
        ],
      ),
    );
  }
}
