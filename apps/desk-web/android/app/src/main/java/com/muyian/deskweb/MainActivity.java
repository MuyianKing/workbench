package com.muyian.deskweb;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.ApplicationInfo;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.Rect;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Looper;
import android.util.Log;
import android.view.DisplayCutout;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.ConsoleMessage;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.webkit.ValueCallback;
import android.widget.FrameLayout;

import java.io.IOException;
import java.io.InputStream;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * desk-web 的最小 Android WebView 壳：把 apps/desk-web/dist 作为本地 https 源
 * （https://appassets.local/... 在 shouldInterceptRequest 里读 assets）加载，
 * 这样是安全上下文（WebCrypto / localStorage 正常），页面里的 wss 信令与 WebRTC 走 WebView 原生能力。
 */
public class MainActivity extends Activity {
  private static final String TAG = "DeskWeb";
  private static final String HOST = "appassets.local";
  /** 网页 <input type=file> 拉起的系统文件选择器结果码 */
  private static final int REQ_PICK_FILES = 1001;

  private WebView webView;
  private FrameLayout root;
  private View fullscreenView;
  private ValueCallback<Uri[]> fileChooserCallback;
  private WebChromeClient.CustomViewCallback fullscreenCallback;
  private String safeInsetsScript = "";
  private boolean pageFinished;
  /** 会话页里用户手动锁定的屏幕方向（锁定后不随传感器旋转） */
  private boolean orientationLocked;
  private int lockedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
  /** 是否已进入当前 viewer.html 会话页（进入时默认锁定横屏，用户解锁后不再重置） */
  private boolean viewerEntered;
  /** 当前页面是否是 viewer.html 会话页：会话页沉浸隐藏系统栏，首页显示系统状态栏 / 导航栏 */
  private boolean viewerPage;
  /** 系统栏图标是否用浅色主题的深色图标（跟随网页主题，默认浅色） */
  private boolean lightSystemBars = true;

  @Override
  protected void onCreate(Bundle savedInstanceState) {
    super.onCreate(savedInstanceState);
    requestWindowFeature(Window.FEATURE_NO_TITLE);
    Window window = getWindow();
    window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
    window.addFlags(WindowManager.LayoutParams.FLAG_DRAWS_SYSTEM_BAR_BACKGROUNDS);
    window.setStatusBarColor(Color.TRANSPARENT);
    window.setNavigationBarColor(Color.TRANSPARENT);
    if (Build.VERSION.SDK_INT >= 30) {
      window.setDecorFitsSystemWindows(false);
    }
    if (Build.VERSION.SDK_INT >= 28) {
      window.getAttributes().layoutInDisplayCutoutMode =
          WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
    }

    root = new FrameLayout(this);
    root.setBackgroundColor(Color.BLACK);

    webView = new WebView(this);
    webView.setBackgroundColor(Color.BLACK);
    WebSettings settings = webView.getSettings();
    settings.setJavaScriptEnabled(true);
    settings.setDomStorageEnabled(true);
    settings.setMediaPlaybackRequiresUserGesture(false);
    settings.setSupportZoom(false);
    settings.setBuiltInZoomControls(false);
    settings.setDisplayZoomControls(false);
    settings.setAllowFileAccess(false);
    // 文件选择器返回 content:// URI，WebView 读取选中的文件需要内容访问
    settings.setAllowContentAccess(true);
    // 网页的 window.DeskNative：让桥接层的剪贴板读写走系统剪贴板（WebView 里 navigator.clipboard.readText 常被拒）
    webView.addJavascriptInterface(new ClipboardBridge(), "DeskNative");
    if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
      WebView.setWebContentsDebuggingEnabled(true);
    }

    webView.setWebViewClient(new AssetClient());
    webView.setWebChromeClient(new ChromeClient());
    root.addView(webView, new FrameLayout.LayoutParams(
        FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
    // 视频播放器式全屏：壳层不垫系统栏（顶部/左右安全区交给页面浮层避让），
    // 只有输入法弹出时把根容器底边抬到键盘上方，保证验证码输入框不被盖住。
    root.setOnApplyWindowInsetsListener((v, insets) -> {
      int imeBottom = 0;
      int cutTop = 0;
      int cutRight = 0;
      int cutBottom = 0;
      int cutLeft = 0;
      if (Build.VERSION.SDK_INT >= 30) {
        imeBottom = insets.getInsets(WindowInsets.Type.ime()).bottom;
        Insets cut = insets.getInsets(WindowInsets.Type.displayCutout());
        cutTop = cut.top;
        cutRight = cut.right;
        cutBottom = cut.bottom;
        cutLeft = cut.left;
        if (showSystemBars()) {
          // 显示系统状态栏 / 导航栏时把系统栏占位也算进页面安全区（页面背景仍铺满到栏后）
          Insets bars = insets.getInsets(WindowInsets.Type.systemBars());
          cutTop = Math.max(cutTop, bars.top);
          cutRight = Math.max(cutRight, bars.right);
          cutBottom = Math.max(cutBottom, bars.bottom);
          cutLeft = Math.max(cutLeft, bars.left);
        }
      } else {
        imeBottom = insets.getSystemWindowInsetBottom();
        if (Build.VERSION.SDK_INT >= 28) {
          DisplayCutout dc = insets.getDisplayCutout();
          if (dc != null) {
            cutTop = dc.getSafeInsetTop();
            cutRight = dc.getSafeInsetRight();
            cutBottom = dc.getSafeInsetBottom();
            cutLeft = dc.getSafeInsetLeft();
          }
        }
        if (showSystemBars()) {
          cutTop = Math.max(cutTop, insets.getSystemWindowInsetTop());
          cutRight = Math.max(cutRight, insets.getSystemWindowInsetRight());
          cutLeft = Math.max(cutLeft, insets.getSystemWindowInsetLeft());
        }
      }
      v.setPadding(0, 0, 0, imeBottom);
      updateSafeInsets(cutTop, cutRight, cutBottom, cutLeft);
      return insets;
    });
    setContentView(root);
    root.requestApplyInsets();
    root.post(this::applyImmersive);

    if (savedInstanceState != null) {
      webView.restoreState(savedInstanceState);
    } else {
      webView.loadUrl("https://" + HOST + "/index.html");
    }
  }

  /** 当前是否需要显示系统状态栏 / 导航栏：首页始终显示，会话页仅在竖屏时显示（横屏沉浸全屏） */
  private boolean showSystemBars() {
    if (!viewerPage) return true;
    return getResources().getConfiguration().orientation != Configuration.ORIENTATION_LANDSCAPE;
  }

  /**
   * 首页显示系统状态栏 / 导航栏（图标明暗跟随网页主题）；会话页横屏沉浸隐藏、竖屏仍显示，
   * 边缘滑动临时呼出。API 30+ 用 WindowInsetsController，旧版用 SYSTEM_UI_FLAG。
   */
  private void applyImmersive() {
    boolean showBars = showSystemBars();
    // 首页跟随网页主题；会话页固定深色主题，始终用浅色图标
    boolean darkIcons = !viewerPage && lightSystemBars;
    if (Build.VERSION.SDK_INT >= 30) {
      WindowInsetsController controller = getWindow().getInsetsController();
      if (controller != null) {
        int lightMask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
            | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
        if (!showBars) {
          controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
          controller.hide(WindowInsets.Type.systemBars());
          controller.setSystemBarsAppearance(0, lightMask);
        } else {
          controller.show(WindowInsets.Type.systemBars());
          controller.setSystemBarsAppearance(darkIcons ? lightMask : 0, lightMask);
        }
      }
    } else {
      View decor = getWindow().getDecorView();
      int base = View.SYSTEM_UI_FLAG_LAYOUT_STABLE
          | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
          | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN;
      if (!showBars) {
        decor.setSystemUiVisibility(base
            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
            | View.SYSTEM_UI_FLAG_FULLSCREEN
            | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
      } else {
        int flags = base;
        if (darkIcons) {
          flags |= View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR | View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
        }
        decor.setSystemUiVisibility(flags);
      }
    }
    if (root != null) root.requestApplyInsets();
  }

  @Override
  public void onWindowFocusChanged(boolean hasFocus) {
    super.onWindowFocusChanged(hasFocus);
    if (hasFocus) applyImmersive();
  }

  @Override
  public void onResume() {
    super.onResume();
    applyImmersive();
  }

  private boolean isViewerUrl(String url) {
    try {
      Uri uri = Uri.parse(url);
      String path = uri.getPath();
      return path != null && path.endsWith("/viewer.html");
    } catch (Exception e) {
      return false;
    }
  }

  /** 首页（连接界面）固定竖屏并显示系统栏；进入 viewer.html 会话页后默认锁定横屏并沉浸全屏 */
  private void applyOrientation(String url) {
    boolean viewer = isViewerUrl(url);
    boolean pageChanged = viewerPage != viewer;
    viewerPage = viewer;
    if (!viewer) {
      viewerEntered = false;
      orientationLocked = false;
      lockedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
    } else if (!viewerEntered) {
      viewerEntered = true;
      orientationLocked = true;
      lockedOrientation = ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE;
    }
    int target;
    if (!viewer) {
      target = ActivityInfo.SCREEN_ORIENTATION_PORTRAIT;
    } else if (orientationLocked) {
      target = lockedOrientation;
    } else {
      target = ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR;
    }
    if (getRequestedOrientation() != target) {
      setRequestedOrientation(target);
    }
    if (pageChanged) {
      applyImmersive();
    }
  }

  @Override
  public void onConfigurationChanged(Configuration newConfig) {
    super.onConfigurationChanged(newConfig);
    applyImmersive();
    if (root != null) root.requestApplyInsets();
  }

  private String cssPx(int px) {
    float dp = px / getResources().getDisplayMetrics().density;
    return String.format(Locale.ROOT, "%.1fpx", dp);
  }

  /** 把挖孔 / 系统栏安全边距写进页面 CSS 变量（--safe-top 等），浮层控件按它内缩，画面本身仍满屏。 */
  private void updateSafeInsets(int top, int right, int bottom, int left) {
    boolean themedBars = viewerPage && showSystemBars();
    String script =
        "document.documentElement.style.setProperty('--safe-top','" + cssPx(top) + "');"
            + "document.documentElement.style.setProperty('--safe-right','" + cssPx(right) + "');"
            + "document.documentElement.style.setProperty('--safe-bottom','" + cssPx(bottom) + "');"
            + "document.documentElement.style.setProperty('--safe-left','" + cssPx(left) + "');"
            + "document.documentElement.classList.toggle('viewer-themed-bars'," + themedBars + ");";
    if (script.equals(safeInsetsScript)) return;
    safeInsetsScript = script;
    if (webView != null && pageFinished) webView.evaluateJavascript(script, null);
  }

  @Override
  protected void onSaveInstanceState(Bundle outState) {
    super.onSaveInstanceState(outState);
    if (webView != null) webView.saveState(outState);
  }

  /** 系统文件选择器返回：支持单选与一次多选，把选中的 URI 交回 WebView 的 <input type=file> */
  @Override
  protected void onActivityResult(int requestCode, int resultCode, Intent data) {
    if (requestCode == REQ_PICK_FILES) {
      ValueCallback<Uri[]> callback = fileChooserCallback;
      fileChooserCallback = null;
      if (callback == null) {
        super.onActivityResult(requestCode, resultCode, data);
        return;
      }
      Uri[] result = null;
      if (resultCode == RESULT_OK && data != null) {
        ClipData clip = data.getClipData();
        if (clip != null && clip.getItemCount() > 0) {
          result = new Uri[clip.getItemCount()];
          for (int i = 0; i < clip.getItemCount(); i++) {
            result[i] = clip.getItemAt(i).getUri();
          }
        } else if (data.getData() != null) {
          result = new Uri[]{ data.getData() };
        }
      }
      callback.onReceiveValue(result);
      return;
    }
    super.onActivityResult(requestCode, resultCode, data);
  }

  @Override
  protected void onDestroy() {
    if (fileChooserCallback != null) {
      fileChooserCallback.onReceiveValue(null);
      fileChooserCallback = null;
    }
    if (webView != null) {
      webView.stopLoading();
      webView.setWebChromeClient(null);
      webView.setWebViewClient(null);
      webView.destroy();
      webView = null;
    }
    super.onDestroy();
  }

  @Override
  public void onBackPressed() {
    if (fullscreenView != null) {
      hideFullscreen();
      return;
    }
    if (webView != null && webView.canGoBack()) {
      webView.goBack();
      return;
    }
    super.onBackPressed();
  }

  private void hideFullscreen() {
    if (fullscreenView == null) return;
    root.removeView(fullscreenView);
    fullscreenView = null;
    if (webView != null) webView.setVisibility(View.VISIBLE);
    if (fullscreenCallback != null) {
      fullscreenCallback.onCustomViewHidden();
      fullscreenCallback = null;
    }
  }

  private static String mimeOf(String path) {
    String p = path.toLowerCase(Locale.ROOT);
    if (p.endsWith(".html")) return "text/html";
    if (p.endsWith(".js") || p.endsWith(".mjs")) return "application/javascript";
    if (p.endsWith(".css")) return "text/css";
    if (p.endsWith(".json")) return "application/json";
    if (p.endsWith(".svg")) return "image/svg+xml";
    if (p.endsWith(".png")) return "image/png";
    if (p.endsWith(".jpg") || p.endsWith(".jpeg")) return "image/jpeg";
    if (p.endsWith(".ico")) return "image/x-icon";
    if (p.endsWith(".wasm")) return "application/wasm";
    if (p.endsWith(".woff2")) return "font/woff2";
    if (p.endsWith(".woff")) return "font/woff";
    if (p.endsWith(".txt")) return "text/plain";
    return "application/octet-stream";
  }

  private static String encodingOf(String path) {
    String p = path.toLowerCase(Locale.ROOT);
    if (p.endsWith(".html") || p.endsWith(".js") || p.endsWith(".mjs") || p.endsWith(".css")
        || p.endsWith(".json") || p.endsWith(".svg") || p.endsWith(".txt")) {
      return "utf-8";
    }
    return null;
  }

  /** 同步放到主线程执行（JS 接口在后台线程调用，剪贴板读写要在主线程且读/写返回时已生效） */
  private void runOnUiThreadSync(Runnable r) {
    if (Looper.myLooper() == Looper.getMainLooper()) {
      r.run();
      return;
    }
    CountDownLatch latch = new CountDownLatch(1);
    runOnUiThread(() -> {
      try {
        r.run();
      } finally {
        latch.countDown();
      }
    });
    try {
      latch.await(800, TimeUnit.MILLISECONDS);
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
    }
  }

  /**
   * 排除系统边缘手势区域（右侧工具栏拖动把手）：避免 Android 手势导航的返回手势
   * 或厂商侧边栏抢走纵向拖动，造成拖动卡顿 / 中断。rect 单位是 CSS px（= dp），空矩形清除。
   */
  private void applyGestureExclusion(float left, float top, float right, float bottom) {
    if (Build.VERSION.SDK_INT < 29 || webView == null) return;
    float density = getResources().getDisplayMetrics().density;
    int l = Math.round(left * density);
    int t = Math.round(top * density);
    int r = Math.round(right * density);
    int b = Math.round(bottom * density);
    if (r <= l || b <= t) {
      webView.setSystemGestureExclusionRects(Collections.emptyList());
      return;
    }
    Rect rect = new Rect(l, t, r, b);
    Rect bounds = new Rect(0, 0, webView.getWidth(), webView.getHeight());
    if (!rect.intersect(bounds)) {
      webView.setSystemGestureExclusionRects(Collections.emptyList());
      return;
    }
    List<Rect> rects = Collections.singletonList(rect);
    webView.setSystemGestureExclusionRects(rects);
  }

  /** 网页桥接层（bridge.ts）用的系统剪贴板、屏幕方向与手势排除接口 */
  private class ClipboardBridge {
    @JavascriptInterface
    public String getClipboardText() {
      final String[] out = { "" };
      runOnUiThreadSync(() -> {
        try {
          ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
          if (cm != null && cm.hasPrimaryClip()) {
            ClipData clip = cm.getPrimaryClip();
            if (clip != null && clip.getItemCount() > 0) {
              CharSequence cs = clip.getItemAt(0).coerceToText(MainActivity.this);
              if (cs != null) out[0] = cs.toString();
            }
          }
        } catch (Exception e) {
          Log.w(TAG, "读剪贴板失败", e);
        }
      });
      return out[0];
    }

    @JavascriptInterface
    public void setClipboardText(String text) {
      final String value = text == null ? "" : text;
      runOnUiThreadSync(() -> {
        try {
          ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
          if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("workbench", value));
        } catch (Exception e) {
          Log.w(TAG, "写剪贴板失败", e);
        }
      });
    }

    @JavascriptInterface
    public void setGestureExclusionRect(final float left, final float top, final float right, final float bottom) {
      runOnUiThreadSync(() -> applyGestureExclusion(left, top, right, bottom));
    }

    @JavascriptInterface
    public boolean isOrientationLocked() {
      final boolean[] out = { false };
      runOnUiThreadSync(() -> out[0] = orientationLocked);
      return out[0];
    }

    /** 网页主题变化时同步系统栏图标明暗（首页显示系统状态栏 / 导航栏） */
    @JavascriptInterface
    public void setSystemBarTheme(String theme) {
      final boolean light = !"dark".equals(theme);
      runOnUiThreadSync(() -> {
        if (lightSystemBars == light) return;
        lightSystemBars = light;
        applyImmersive();
      });
    }

    /**
     * 锁定当前朝向 / 解锁恢复自动旋转。
     * 仅在 viewer.html 会话页生效：用 SCREEN_ORIENTATION_LOCKED 锁住当前实际朝向（不翻转 180°），
     * 解锁后恢复 FULL_SENSOR（进入会话页时默认已锁定横屏）。
     */
    @JavascriptInterface
    public boolean setOrientationLock(final boolean locked) {
      final boolean[] out = { false };
      runOnUiThreadSync(() -> {
        boolean viewer = webView != null && isViewerUrl(webView.getUrl());
        if (!viewer) {
          orientationLocked = false;
          lockedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
          out[0] = false;
          return;
        }
        if (locked) {
          orientationLocked = true;
          lockedOrientation = ActivityInfo.SCREEN_ORIENTATION_LOCKED;
          setRequestedOrientation(lockedOrientation);
        } else {
          orientationLocked = false;
          lockedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
          setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR);
        }
        out[0] = orientationLocked;
      });
      return out[0];
    }
  }

  private WebResourceResponse notFound() {
    Map<String, String> headers = new HashMap<>();
    headers.put("Cache-Control", "no-store");
    return new WebResourceResponse("text/plain", "utf-8", 404, "Not Found", headers, null);
  }

  private WebResourceResponse openAsset(String rawPath) {
    String path = rawPath == null ? "" : rawPath;
    if (path.isEmpty() || path.equals("/")) path = "/index.html";
    String clean = path.startsWith("/") ? path.substring(1) : path;
    if (clean.isEmpty()) clean = "index.html";
    if (clean.contains("..")) return notFound();
    try {
      InputStream in = getAssets().open(clean);
      return new WebResourceResponse(mimeOf(clean), encodingOf(clean), in);
    } catch (IOException e) {
      return notFound();
    }
  }

  private class AssetClient extends WebViewClient {
    @Override
    public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {
      Uri uri = request.getUrl();
      if (uri != null && "https".equalsIgnoreCase(uri.getScheme()) && HOST.equalsIgnoreCase(uri.getHost())) {
        return openAsset(uri.getPath());
      }
      return null;
    }

    @Override
    public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
      Uri uri = request.getUrl();
      // 只允许本地资源页内导航；外链（如果有）不接管
      return !(uri != null && "https".equalsIgnoreCase(uri.getScheme()) && HOST.equalsIgnoreCase(uri.getHost()));
    }

    @Override
    public void onPageStarted(WebView view, String url, Bitmap favicon) {
      super.onPageStarted(view, url, favicon);
      pageFinished = false;
      applyGestureExclusion(0, 0, 0, 0);
      applyOrientation(url);
    }

    @Override
    public void onPageFinished(WebView view, String url) {
      super.onPageFinished(view, url);
      pageFinished = true;
      applyOrientation(url);
      if (!safeInsetsScript.isEmpty()) {
        view.evaluateJavascript(safeInsetsScript, null);
      } else if (root != null) {
        root.requestApplyInsets();
      }
    }
  }

  private class ChromeClient extends WebChromeClient {
    @Override
    public void onShowCustomView(View view, CustomViewCallback callback) {
      if (fullscreenView != null) {
        callback.onCustomViewHidden();
        return;
      }
      fullscreenView = view;
      fullscreenCallback = callback;
      root.addView(view, new FrameLayout.LayoutParams(
          FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
      if (webView != null) webView.setVisibility(View.GONE);
    }

    @Override
    public void onHideCustomView() {
      hideFullscreen();
    }

    /** 网页里隐藏的 <input type=file> 被点击时拉起系统文件选择器（可多选） */
    @Override
    public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback,
        FileChooserParams params) {
      if (fileChooserCallback != null) {
        fileChooserCallback.onReceiveValue(null);
        fileChooserCallback = null;
      }
      fileChooserCallback = callback;
      Intent intent = new Intent(Intent.ACTION_GET_CONTENT);
      intent.addCategory(Intent.CATEGORY_OPENABLE);
      intent.setType("*/*");
      intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
      try {
        startActivityForResult(Intent.createChooser(intent, "选择要发送的文件"), REQ_PICK_FILES);
      } catch (Exception e) {
        Log.w(TAG, "打不开文件选择器", e);
        fileChooserCallback = null;
        callback.onReceiveValue(null);
        return false;
      }
      return true;
    }

    @Override
    public boolean onConsoleMessage(ConsoleMessage msg) {
      Log.d(TAG, msg.message() + " @ " + msg.lineNumber() + " " + msg.sourceId());
      return true;
    }
  }
}
