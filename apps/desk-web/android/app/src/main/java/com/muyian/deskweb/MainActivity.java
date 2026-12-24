package com.muyian.deskweb;

import android.app.Activity;
import android.content.pm.ApplicationInfo;
import android.graphics.Color;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.webkit.ConsoleMessage;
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

  @Override
  protected void onCreate(Bundle savedInstanceState) {
    super.onCreate(savedInstanceState);
    requestWindowFeature(Window.FEATURE_NO_TITLE);
    getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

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
    if ((getApplicationInfo().flags & ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
      WebView.setWebContentsDebuggingEnabled(true);
    }

    webView.setWebViewClient(new AssetClient());
    webView.setWebChromeClient(new ChromeClient());
    root.addView(webView, new FrameLayout.LayoutParams(
        FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT));
    // Android 15+ 强制 edge-to-edge：内容默认画在状态栏/导航栏下面，网页顶部的小把手会被状态栏拦截点击。
    // 给根容器按系统栏 + 刘海 + 输入法留出内边距，页面内容始终落在可点区域内。
    root.setOnApplyWindowInsetsListener((v, insets) -> {
      int top = 0;
      int bottom = 0;
      if (Build.VERSION.SDK_INT >= 30) {
        Insets bars = insets.getInsets(WindowInsets.Type.systemBars()
            | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
        top = bars.top;
        bottom = bars.bottom;
      } else {
        top = insets.getSystemWindowInsetTop();
        bottom = insets.getSystemWindowInsetBottom();
      }
      v.setPadding(0, top, 0, bottom);
      return insets;
    });
    setContentView(root);
    root.requestApplyInsets();

    if (savedInstanceState != null) {
      webView.restoreState(savedInstanceState);
    } else {
      webView.loadUrl("https://" + HOST + "/index.html");
    }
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
