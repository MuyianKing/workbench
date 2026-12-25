package com.muyian.deskweb;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.pm.ApplicationInfo;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Insets;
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
import android.widget.FrameLayout;

import java.io.IOException;
import java.io.InputStream;
import java.util.HashMap;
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

  private WebView webView;
  private FrameLayout root;
  private View fullscreenView;
  private WebChromeClient.CustomViewCallback fullscreenCallback;
  private String safeInsetsScript = "";
  private boolean pageFinished;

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
    settings.setAllowContentAccess(false);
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

  /** API 30+ 用 WindowInsetsController，旧版用 SYSTEM_UI_FLAG；隐藏状态栏与导航栏，边缘滑动临时呼出。 */
  private void applyImmersive() {
    if (Build.VERSION.SDK_INT >= 30) {
      WindowInsetsController controller = getWindow().getInsetsController();
      if (controller != null) {
        controller.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        controller.hide(WindowInsets.Type.systemBars());
      }
    } else {
      View decor = getWindow().getDecorView();
      decor.setSystemUiVisibility(
          View.SYSTEM_UI_FLAG_LAYOUT_STABLE
              | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
              | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
              | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
              | View.SYSTEM_UI_FLAG_FULLSCREEN
              | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
    }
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

  /** 把挖孔安全边距写进页面 CSS 变量（--safe-top 等），浮层控件按它内缩，画面本身仍满屏。 */
  private void updateSafeInsets(int top, int right, int bottom, int left) {
    String script =
        "document.documentElement.style.setProperty('--safe-top','" + cssPx(top) + "');"
            + "document.documentElement.style.setProperty('--safe-right','" + cssPx(right) + "');"
            + "document.documentElement.style.setProperty('--safe-bottom','" + cssPx(bottom) + "');"
            + "document.documentElement.style.setProperty('--safe-left','" + cssPx(left) + "');";
    if (script.equals(safeInsetsScript)) return;
    safeInsetsScript = script;
    if (webView != null && pageFinished) webView.evaluateJavascript(script, null);
  }

  @Override
  protected void onSaveInstanceState(Bundle outState) {
    super.onSaveInstanceState(outState);
    if (webView != null) webView.saveState(outState);
  }

  @Override
  protected void onDestroy() {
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

  /** 网页桥接层（bridge.ts）用的系统剪贴板接口 */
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
    }

    @Override
    public void onPageFinished(WebView view, String url) {
      super.onPageFinished(view, url);
      pageFinished = true;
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

    @Override
    public boolean onConsoleMessage(ConsoleMessage msg) {
      Log.d(TAG, msg.message() + " @ " + msg.lineNumber() + " " + msg.sourceId());
      return true;
    }
  }
}
