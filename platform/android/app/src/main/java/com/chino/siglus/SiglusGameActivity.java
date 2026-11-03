package com.chino.siglus;

import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.view.Choreographer;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Toast;
import android.app.AlertDialog;
import java.lang.ref.WeakReference;
import java.util.concurrent.ConcurrentHashMap;

import androidx.activity.OnBackPressedCallback;
import androidx.annotation.NonNull;
import androidx.annotation.Nullable;
import androidx.appcompat.app.AppCompatActivity;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;

/**
 * Android player activity using the same host-driven model as iOS:
 * - Java owns the main loop (Choreographer)
 * - Java owns the Surface lifecycle (SurfaceView)
 * - Rust is stepped via siglus_android_* exported symbols
 *
 * Touch: one-finger tap/drag = mouse pointer + left click, two-finger tap =
 * right click (menu / cancel), two-finger vertical swipe = mouse wheel.
 * Same gesture convention as {@link FramebufferGameActivity}.
 */
public final class SiglusGameActivity extends AppCompatActivity
        implements SurfaceHolder.Callback, Choreographer.FrameCallback, View.OnTouchListener {

    private static final ConcurrentHashMap<Long, WeakReference<SiglusGameActivity>> sActivitiesByHandle = new ConcurrentHashMap<>();

    public static void onNativeMessagebox(long engineHandle, long requestId, int kind, String title, String message) {
        WeakReference<SiglusGameActivity> ref = sActivitiesByHandle.get(engineHandle);
        SiglusGameActivity activity = ref != null ? ref.get() : null;
        if (activity == null) {
            NativeSiglus.submitMessageboxResult(engineHandle, requestId, fallbackMessageboxValue(kind));
            return;
        }
        activity.runOnUiThread(() -> activity.showNativeMessagebox(engineHandle, requestId, kind, title, message));
    }

    private static long fallbackMessageboxValue(int kind) {
        switch (kind) {
            case 0: return 0; // OK
            case 1: return 1; // OK/CANCEL -> CANCEL
            case 2: return 1; // YES/NO -> NO
            case 3: return 2; // YES/NO/CANCEL -> CANCEL
            default: return 0;
        }
    }

    private SurfaceView surfaceView;

    private long handle = 0;
    private boolean running = false;
    /**
     * True while {@link #surfaceView} has a usable {@link Surface}. Android destroys the
     * ANativeWindow whenever the activity stops, so the engine outlives the surface: the frame
     * loop must not run (and must not render into a dead window) until the surface is re-attached.
     */
    private volatile boolean surfaceReady = false;
    private long lastFrameNs = 0;
    /** Set while the Activity is backgrounded so a late engine start stays quiet. */
    private volatile boolean paused = false;

    /** 0x1B is what the host maps to VmKey::Escape, the engine's own cancel/back key. */
    private static final int KEY_ESCAPE = 0x1B;
    /** Two back presses within this window actually leave the game. */
    private static final long BACK_EXIT_WINDOW_MS = 2000L;
    private long lastBackMs = 0L;

    private String gameRoot;

    // ---- Soft keyboard (editbox text input) ----

    /**
     * The engine renders the text an editbox holds itself, so the keyboard anchor
     * never shows anything: {@link SoftKeyboardHost} parks a 1px transparent
     * EditText on the caret and forwards every commit, composition and deletion
     * to the VM.
     */
    private SoftKeyboardHost keyboardHost;

    /** VK codes: what {@code vm_key_from_platform_code} expects (0x08 backspace, 0x0D enter). */
    private static final int ENGINE_KEY_BACKSPACE = 0x08;
    private static final int ENGINE_KEY_ENTER = 0x0D;

    @Override
    protected void onCreate(@Nullable Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        // Fullscreen immersive.
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        setContentView(R.layout.activity_player);

        surfaceView = findViewById(R.id.surface_view);
        LaunchParams p = readLaunchParams();
        if (p == null) {
            Toast.makeText(this, "Missing launch.json", Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        gameRoot = p.gameRoot;

        surfaceView.getHolder().addCallback(this);
        surfaceView.setOnTouchListener(this);
        surfaceView.setFocusable(true);
        surfaceView.setFocusableInTouchMode(true);
        surfaceView.requestFocus();
        surfaceView.setKeepScreenOn(true);

        applyImmersive();
        installBackKeyHandling();
        setupSoftKeyboard();
    }

    /**
     * Android's back gesture must not kill the game outright (the Activity has no back handling of
     * its own, so the platform default finished the Activity and tore the engine down).
     *
     * A single back press is forwarded to the engine as Escape, which is genuinely the game's own
     * cancel key: the scripts use it to close menus, cancel a selection
     * (`selbtn.cancel_enable` / `sel.cancel_enable`) and to skip. Pressing it twice within
     * {@link #BACK_EXIT_WINDOW_MS} leaves the game, so the player is never trapped.
     */
    private void installBackKeyHandling() {
        getOnBackPressedDispatcher().addCallback(this, new OnBackPressedCallback(true) {
            @Override
            public void handleOnBackPressed() {
                long now = SystemClock.uptimeMillis();
                if (lastBackMs != 0L && now - lastBackMs <= BACK_EXIT_WINDOW_MS) {
                    setEnabled(false);
                    getOnBackPressedDispatcher().onBackPressed();
                    return;
                }
                lastBackMs = now;
                if (handle != 0) {
                    NativeSiglus.keyDown(handle, KEY_ESCAPE);
                    NativeSiglus.keyUp(handle, KEY_ESCAPE);
                }
                Toast.makeText(SiglusGameActivity.this, "再按一次返回键退出游戏", Toast.LENGTH_SHORT).show();
            }
        });
    }

    @Override
    protected void onResume() {
        super.onResume();
        paused = false;
        if (handle != 0) {
            NativeSiglus.setAudioPaused(handle, false);
        }
        applyImmersive();
        maybeStartFrameLoop();
    }

    @Override
    protected void onPause() {
        paused = true;
        // Stopping the frame loop freezes the game, but sound plays on the audio
        // device's own thread: mute it or the home screen keeps hearing the BGM.
        if (handle != 0) {
            NativeSiglus.setAudioPaused(handle, true);
        }
        if (keyboardHost != null) {
            keyboardHost.reset();
        }
        stopFrameLoop();
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        stopFrameLoop();
        destroyEngine();
        super.onDestroy();
    }

    private void applyImmersive() {
        final View decor = getWindow().getDecorView();
        WindowInsetsControllerCompat c = ViewCompat.getWindowInsetsController(decor);
        if (c != null) {
            c.hide(WindowInsetsCompat.Type.systemBars());
            c.setSystemBarsBehavior(WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        }
    }

    // ---- Surface lifecycle ----

    @Override
    public void surfaceCreated(@NonNull SurfaceHolder holder) {
        if (handle != 0) {
            // Coming back from the background: Android hands us a new ANativeWindow. Keep the
            // running engine (the player's progress lives in it) and re-attach the window.
            int w = holder.getSurfaceFrame() != null ? holder.getSurfaceFrame().width() : surfaceView.getWidth();
            int h = holder.getSurfaceFrame() != null ? holder.getSurfaceFrame().height() : surfaceView.getHeight();
            surfaceReady = NativeSiglus.setSurface(
                    handle, holder.getSurface(), Math.max(1, w), Math.max(1, h));
            if (!surfaceReady) {
                Toast.makeText(this, "Failed to re-attach rendering surface", Toast.LENGTH_LONG).show();
                return;
            }
        } else {
            ensureEngine(holder);
        }
        maybeStartFrameLoop();
    }

    @Override
    public void surfaceChanged(@NonNull SurfaceHolder holder, int format, int width, int height) {
        if (handle == 0) {
            ensureEngine(holder);
        } else {
            // SurfaceChanged fires frequently (format/size). Avoid recreating the WGPU surface here;
            // just resize the existing swapchain. Surface recreation is handled by surfaceCreated/Destroyed.
            NativeSiglus.resize(handle, width, height);
        }
    }

    @Override
    public void surfaceDestroyed(@NonNull SurfaceHolder holder) {
        // The ANativeWindow behind this Surface is about to become invalid, but the engine must
        // survive: backgrounding the app must not restart the game. Only onDestroy() tears the
        // engine down, so a background/foreground round trip keeps the current scene.
        surfaceReady = false;
        stopFrameLoop();
    }

    private void ensureEngine(@NonNull SurfaceHolder holder) {
        if (handle != 0) {
            return;
        }
        if (gameRoot == null || gameRoot.isEmpty()) {
            Toast.makeText(this, "Missing game root", Toast.LENGTH_LONG).show();
            finish();
            return;
        }

        DisplayMetrics dm = getResources().getDisplayMetrics();
        double scale = dm.density;

        // Must initialize ndk-context before the Rust engine initializes audio backends.
        NativeSiglus.initAndroidContext(getApplicationContext());

        int w = holder.getSurfaceFrame() != null ? holder.getSurfaceFrame().width() : surfaceView.getWidth();
        int h = holder.getSurfaceFrame() != null ? holder.getSurfaceFrame().height() : surfaceView.getHeight();
        if (w <= 0 || h <= 0) {
            w = Math.max(1, surfaceView.getWidth());
            h = Math.max(1, surfaceView.getHeight());
        }

        long hnd = NativeSiglus.create(holder.getSurface(), w, h, scale, gameRoot);
        if (hnd == 0) {
            Toast.makeText(this, "Failed to create engine", Toast.LENGTH_LONG).show();
            finish();
            return;
        }
        handle = hnd;
        surfaceReady = true;
        sActivitiesByHandle.put(handle, new WeakReference<>(this));
        NativeSiglus.setNativeMessageboxCallback(handle);
        NativeSiglus.setAudioPaused(handle, paused);
    }

    private void destroyEngine() {
        if (handle != 0) {
            sActivitiesByHandle.remove(handle);
            NativeSiglus.destroy(handle);
            handle = 0;
        }
    }

    // ---- Frame loop ----

    private void maybeStartFrameLoop() {
        if (!running && handle != 0 && surfaceReady) {
            running = true;
            lastFrameNs = 0;
            Choreographer.getInstance().postFrameCallback(this);
        }
    }

    private void stopFrameLoop() {
        if (running) {
            running = false;
            lastFrameNs = 0;
            Choreographer.getInstance().removeFrameCallback(this);
        }
        // Nothing will pump again to release a waiting edge, and a left button
        // left down would swallow the next gesture once the loop restarts.
        flushPendingLeftRelease(true);
        releaseRightButton();
    }

    @Override
    public void doFrame(long frameTimeNanos) {
        if (!running || handle == 0) {
            return;
        }

        if (lastFrameNs == 0) {
            lastFrameNs = frameTimeNanos;
        }
        long dtNs = frameTimeNanos - lastFrameNs;
        lastFrameNs = frameTimeNanos;

        int dtMs = (int) (dtNs / 1_000_000L);
        if (dtMs < 0) dtMs = 0;
        if (dtMs > 250) dtMs = 250; // clamp (pause/background)

        int stepStatus = NativeSiglus.step(handle, dtMs);
        // One pump is done: the press this step sampled can now be followed by
        // the release that was waiting for a separate pump interval.
        notePump();
        if (stepStatus > 0) {
            finish();
            return;
        }
        if (stepStatus < 0) {
            // Native VM errors are not normal game exits. Stop this frame loop so
            // the same failing instruction is not retried every vsync, but keep
            // the Activity and last frame alive for logcat/debugging.
            running = false;
            return;
        }

        // Pumped: the scene may now be on (or off) an editbox screen, which is
        // what decides whether the soft keyboard should be up.
        if (keyboardHost != null) {
            keyboardHost.update();
        }

        Choreographer.getInstance().postFrameCallback(this);
    }

    // ---- Touch ----

    /**
     * A resting press commits after this timeout, which is also the window in
     * which a second finger turns the gesture into two-finger input. A press
     * that moves further than {@link #LEFT_PRESS_SLOP_DP} commits immediately so
     * drags never lose their start, and a tap that is still resting when the
     * finger lifts commits at release.
     */
    private static final long LEFT_PRESS_DELAY_MS = 90;
    /** Movement (dp) that proves the gesture is a single-finger drag. */
    private static final float LEFT_PRESS_SLOP_DP = 16f;
    /**
     * How long the two-finger tap holds the right button before its release.
     * Like {@link #sendLeftTouch}, the two edges have to land in different pump
     * intervals, and this is longer than one frame at any refresh rate a phone
     * runs at. Same hold as the iOS player.
     */
    private static final long RIGHT_BUTTON_HOLD_MS = 120;
    /**
     * Vertical two-finger travel (dp) that makes one mouse-wheel notch. Measured
     * in dp, not raw pixels: the same gesture on a 1080p phone covers about
     * three times as many pixels as on an iOS point grid, and a tap that merely
     * travels in raw pixels used to be read as a wheel swipe, which then ate the
     * right click.
     */
    private static final float WHEEL_STEP_DP = 48f;
    /** One wheel notch in VM delta units (matches the desktop LineDelta*120 mapping). */
    private static final int WHEEL_NOTCH = 120;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private boolean multiTouch;
    private boolean leftDown;
    private boolean leftPressPending;
    private float downX;
    private float downY;
    private float touchSlopPx = 16f;
    private double lastTouchX;
    private double lastTouchY;
    private float wheelAnchorY;
    private float wheelAccum;
    private float wheelStepPx = 48f;
    private boolean wheelUsed;

    /**
     * Pumps the engine has run since this Activity started. The VM samples its
     * input once per pump and only counts a click whose press it saw while the
     * button was still held, so a press and a release that both arrive between
     * two frames are a single invisible event to it (this is what made the
     * Summer Pockets title and syscom-bar buttons ignore quick taps). Every
     * button edge is therefore delivered on the pump sequence instead of at the
     * moment the finger moved, exactly like iOS.
     */
    private long pumpSeq;
    /** The pump that the current left press was delivered after. */
    private long leftDownPumpSeq = Long.MIN_VALUE;
    private boolean pendingLeftRelease;
    private int pendingLeftReleasePhase;
    private double pendingLeftReleaseX;
    private double pendingLeftReleaseY;
    /** True while the two-finger tap holds the right button down. */
    private boolean rightDown;

    private final Runnable delayedLeftPress = this::commitLeftPress;
    private final Runnable rightButtonRelease = this::releaseRightButton;

    /** Called by {@link #doFrame} once the engine has pumped for this frame. */
    private void notePump() {
        pumpSeq += 1;
        flushPendingLeftRelease(false);
    }

    private void flushPendingLeftRelease(boolean force) {
        if (!pendingLeftRelease) {
            return;
        }
        if (!force && pumpSeq <= leftDownPumpSeq) {
            return;
        }
        pendingLeftRelease = false;
        if (handle == 0) {
            return;
        }
        NativeSiglus.touch(handle, pendingLeftReleasePhase, pendingLeftReleaseX, pendingLeftReleaseY);
    }

    /**
     * Deliver a left-button edge on the pump sequence: the press goes out at
     * once, and a release that arrives in the same pump interval as that press
     * waits for the next frame so the engine can observe press, then release.
     */
    private void sendLeftTouch(int phase, double x, double y) {
        if (handle == 0) {
            return;
        }
        if (phase == 0) {
            // A new press must never overtake the release it follows, and that
            // release belongs to the previous position, not to this one.
            flushPendingLeftRelease(true);
            leftDownPumpSeq = pumpSeq;
            NativeSiglus.touch(handle, 0, x, y);
            return;
        }
        if ((phase == 2 || phase == 3) && running && pumpSeq == leftDownPumpSeq) {
            pendingLeftRelease = true;
            pendingLeftReleasePhase = phase;
            pendingLeftReleaseX = x;
            pendingLeftReleaseY = y;
            return;
        }
        NativeSiglus.touch(handle, phase, x, y);
    }

    /**
     * Deliver the right-button edges of the two-finger tap. They are deliberately
     * kept apart in time, the way a desktop right click is, so the script gets a
     * pump in which the button is held and can answer it.
     */
    private void triggerRightClick() {
        if (handle == 0) {
            return;
        }
        NativeSiglus.touch(handle, 1, lastTouchX, lastTouchY);
        NativeSiglus.rightButton(handle, true);
        rightDown = true;
        handler.removeCallbacks(rightButtonRelease);
        handler.postDelayed(rightButtonRelease, RIGHT_BUTTON_HOLD_MS);
    }

    private void releaseRightButton() {
        if (!rightDown) {
            return;
        }
        rightDown = false;
        handler.removeCallbacks(rightButtonRelease);
        if (handle != 0) {
            NativeSiglus.rightButton(handle, false);
        }
    }

    private void commitLeftPress() {
        if (!leftPressPending || handle == 0) {
            return;
        }
        leftPressPending = false;
        leftDown = true;
        sendLeftTouch(0, lastTouchX, lastTouchY);
    }

    @Override
    public boolean onTouch(View v, MotionEvent e) {
        if (handle == 0 || e == null) {
            return false;
        }

        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN: {
                // A new gesture starts from a clean button state; a right click
                // still held from the previous two-finger tap has to let go first.
                releaseRightButton();
                flushPendingLeftRelease(true);
                multiTouch = false;
                wheelUsed = false;
                wheelAccum = 0;
                downX = e.getX();
                downY = e.getY();
                float density = getResources().getDisplayMetrics().density;
                touchSlopPx = LEFT_PRESS_SLOP_DP * density;
                wheelStepPx = WHEEL_STEP_DP * density;
                lastTouchX = e.getX();
                lastTouchY = e.getY();
                // Position the pointer at once; the button state follows by slop,
                // by timeout, or at release.
                NativeSiglus.touch(handle, 1, lastTouchX, lastTouchY);
                leftPressPending = true;
                handler.postDelayed(delayedLeftPress, LEFT_PRESS_DELAY_MS);
                return true;
            }
            case MotionEvent.ACTION_POINTER_DOWN: {
                if (multiTouch) {
                    return true;
                }
                // The gesture is a right click or a wheel swipe now, so release the
                // left button that the first finger is holding.
                multiTouch = true;
                handler.removeCallbacks(delayedLeftPress);
                leftPressPending = false;
                if (leftDown) {
                    leftDown = false;
                    sendLeftTouch(2, lastTouchX, lastTouchY);
                }
                wheelAnchorY = averageY(e);
                wheelAccum = 0;
                return true;
            }
            case MotionEvent.ACTION_POINTER_UP: {
                // The gesture is decided when the last finger lifts. Ignoring the
                // first lift keeps a two-finger tap from becoming a wheel notch or
                // a pointer drag, which used to eat the right click.
                return true;
            }
            case MotionEvent.ACTION_MOVE: {
                if (multiTouch) {
                    if (e.getPointerCount() < 2) {
                        // One finger is already up: the swipe is over, and the
                        // lone finger left on the glass must not move anything.
                        return true;
                    }
                    float y = averageY(e);
                    wheelAccum += y - wheelAnchorY;
                    wheelAnchorY = y;
                    while (Math.abs(wheelAccum) >= wheelStepPx) {
                        // Swipe down = wheel up (open backlog), swipe up = advance.
                        boolean up = wheelAccum > 0;
                        NativeSiglus.wheel(handle, up ? WHEEL_NOTCH : -WHEEL_NOTCH);
                        wheelAccum += up ? -wheelStepPx : wheelStepPx;
                        wheelUsed = true;
                    }
                } else {
                    lastTouchX = e.getX();
                    lastTouchY = e.getY();
                    if (leftPressPending) {
                        double dx = e.getX() - downX;
                        double dy = e.getY() - downY;
                        if (dx * dx + dy * dy >= (double) touchSlopPx * touchSlopPx) {
                            commitLeftPress();
                        }
                    }
                    NativeSiglus.touch(handle, 1, lastTouchX, lastTouchY);
                }
                return true;
            }
            case MotionEvent.ACTION_UP: {
                handler.removeCallbacks(delayedLeftPress);
                lastTouchX = e.getX();
                lastTouchY = e.getY();
                if (multiTouch) {
                    if (!wheelUsed) {
                        triggerRightClick();
                    }
                } else if (leftPressPending) {
                    // Resting tap: commit the press at release, then let
                    // sendLeftTouch keep the release out of this pump interval.
                    leftPressPending = false;
                    sendLeftTouch(0, lastTouchX, lastTouchY);
                    sendLeftTouch(2, lastTouchX, lastTouchY);
                } else if (leftDown) {
                    leftDown = false;
                    sendLeftTouch(2, lastTouchX, lastTouchY);
                } else {
                    NativeSiglus.touch(handle, 1, lastTouchX, lastTouchY);
                }
                multiTouch = false;
                return true;
            }
            case MotionEvent.ACTION_CANCEL: {
                handler.removeCallbacks(delayedLeftPress);
                leftPressPending = false;
                if (leftDown) {
                    leftDown = false;
                    sendLeftTouch(3, lastTouchX, lastTouchY);
                }
                releaseRightButton();
                multiTouch = false;
                wheelAccum = 0;
                return true;
            }
            default:
                return false;
        }
    }

    private static float averageY(MotionEvent ev) {
        float sum = 0;
        for (int i = 0; i < ev.getPointerCount(); i++) {
            sum += ev.getY(i);
        }
        return sum / Math.max(1, ev.getPointerCount());
    }


    private void showNativeMessagebox(long engineHandle, long requestId, int kind, String title, String message) {
        if (isFinishing() || isDestroyed()) {
            NativeSiglus.submitMessageboxResult(engineHandle, requestId, fallbackMessageboxValue(kind));
            return;
        }

        AlertDialog.Builder builder = new AlertDialog.Builder(this);
        builder.setTitle((title == null || title.isEmpty()) ? "Siglus" : title);
        builder.setMessage(message == null ? "" : message);
        builder.setCancelable(true);

        switch (kind) {
            case 0: // OK
                builder.setPositiveButton("OK", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                builder.setOnCancelListener(dialog -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                break;
            case 1: // OK/CANCEL
                builder.setPositiveButton("OK", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                builder.setNegativeButton("Cancel", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 1));
                builder.setOnCancelListener(dialog -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 1));
                break;
            case 2: // YES/NO
                builder.setPositiveButton("Yes", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                builder.setNegativeButton("No", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 1));
                builder.setOnCancelListener(dialog -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 1));
                break;
            case 3: // YES/NO/CANCEL
                builder.setPositiveButton("Yes", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                builder.setNegativeButton("No", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 1));
                builder.setNeutralButton("Cancel", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 2));
                builder.setOnCancelListener(dialog -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 2));
                break;
            default:
                builder.setPositiveButton("OK", (dialog, which) -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                builder.setOnCancelListener(dialog -> NativeSiglus.submitMessageboxResult(engineHandle, requestId, 0));
                break;
        }

        AlertDialog dialog = builder.create();
        dialog.setOnDismissListener(null);
        dialog.show();
    }

    // ---- Soft keyboard plumbing ----

    /** What the keyboard host needs of the VM, polled once per pumped frame. */
    private final SoftKeyboardHost.Engine editboxKeyboard = new SoftKeyboardHost.Engine() {
        @Override
        @Nullable
        public int[] caretArea() {
            return handle == 0 ? null : NativeSiglus.imeArea(handle);
        }

        @Override
        public void commitText(String text) {
            if (handle != 0) {
                NativeSiglus.textInput(handle, text);
            }
        }

        @Override
        public void preeditText(@Nullable String text, int cursorStart, int cursorEnd) {
            if (handle != 0) {
                NativeSiglus.imePreedit(handle, text, cursorStart, cursorEnd);
            }
        }

        @Override
        public void sendBackspace() {
            sendEngineKey(ENGINE_KEY_BACKSPACE);
        }

        @Override
        public void sendEnter() {
            sendEngineKey(ENGINE_KEY_ENTER);
        }
    };

    private void setupSoftKeyboard() {
        keyboardHost = new SoftKeyboardHost(
                this, (ViewGroup) surfaceView.getParent(), surfaceView, editboxKeyboard);
    }

    /** One engine keypress as a VK-code down/up pair (0x08 backspace, 0x0D enter). */
    private void sendEngineKey(int vkCode) {
        if (handle == 0) {
            return;
        }
        NativeSiglus.keyDown(handle, vkCode);
        NativeSiglus.keyUp(handle, vkCode);
    }

    // ---- Launch contract ----

    private static final class LaunchParams {
        final String gameRoot;

        LaunchParams(String gameRoot) {
            this.gameRoot = gameRoot;
        }
    }

    @Nullable
    private LaunchParams readLaunchParams() {
        try {
            File base = new File(getFilesDir(), "SiglusLauncher");
            File f = new File(base, "launch.json");
            if (!f.isFile()) {
                return null;
            }
            byte[] data;
            try (FileInputStream in = new FileInputStream(f);
                 ByteArrayOutputStream out = new ByteArrayOutputStream()) {
                byte[] buf = new byte[8192];
                int n;
                while ((n = in.read(buf)) >= 0) {
                    if (n > 0) {
                        out.write(buf, 0, n);
                    }
                }
                data = out.toByteArray();
            }
            String s = new String(data, StandardCharsets.UTF_8);
            JSONObject o = new JSONObject(s);
            String root = o.optString("game_root_utf8", "");
            if (root == null || root.isEmpty()) {
                return null;
            }
            return new LaunchParams(root);
        } catch (Throwable t) {
            return null;
        }
    }
}
