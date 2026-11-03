package com.chino.siglus;

import android.app.Activity;
import android.content.Context;
import android.graphics.Color;
import android.graphics.Rect;
import android.os.Build;
import android.os.SystemClock;
import android.text.InputType;
import android.util.Log;
import android.util.TypedValue;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.FrameLayout;

import androidx.annotation.Nullable;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowInsetsCompat;

import java.util.Arrays;

/**
 * Anchors the system keyboard to whatever the running game is being typed into.
 *
 * The game draws its own text fields, so the host keeps an invisible one-pixel
 * {@link EditText} parked on the engine's caret: the IME needs a real view to
 * talk to, but the engine owns the content, so every commit, composition and
 * deletion is forwarded instead of edited locally.
 *
 * The keyboard is asked for once per pumped frame, because a scene takes or
 * drops its text field between frames and nothing else wakes the host.
 */
final class SoftKeyboardHost {

    /** The running game, as far as the keyboard is concerned. */
    interface Engine {
        /** Caret rect {x, y, w, h} in container pixels, or null when nothing is being typed into. */
        @Nullable
        int[] caretArea();

        /** Text the IME settled (converted). */
        void commitText(String text);

        /** In-composition (pre-edit) text; null or empty ends it. Engines that do not draw it ignore this. */
        void preeditText(@Nullable String text, int cursorStart, int cursorEnd);

        void sendBackspace();

        void sendEnter();

        /**
         * Text already in the field before the caret. IMEs quietly drop a
         * backspace when this is empty, so an engine that keeps its own text
         * must report it here.
         */
        default String textBeforeCaret() {
            return "";
        }
    }

    /** Whether the keyboard is up is read from the real IME insets, never from {@code isAcceptingText()}. */
    private static final String TAG = "SiglusIME";
    /** Throttle for retrying showSoftInput while the IME has not attached yet. */
    private static final long SHOW_RETRY_MS = 250L;
    /**
     * Retry ceiling. A programmatic focus does not count as the user asking for a
     * keyboard, so the first requests are often refused; retry until it lands, but
     * give up so a keyboard the player hid on purpose is not forced back up.
     */
    private static final int SHOW_MAX_ATTEMPTS = 12;
    /** Gap (dp) kept between the caret and the top edge of the keyboard. */
    private static final float CARET_CLEARANCE_DP = 24f;
    /** Caret y travel (px) that still counts as typing in the same field. */
    private static final int CARET_ROW_TOLERANCE_PX = 4;

    private final Context context;
    private final ViewGroup container;
    private final View gameView;
    private final Engine engine;
    private final InputMethodManager inputMethodManager;

    private final Proxy proxy;
    @Nullable private int[] lastCaretArea;
    private boolean keyboardWanted;
    private int showAttempts;
    private long lastShowAttemptMs;
    private boolean composing;
    private String lastComposingText = "";
    /** Text this session forwarded to the engine, for engines that cannot report their own. */
    private String forwardedText = "";

    SoftKeyboardHost(Activity activity, ViewGroup container, View gameView, Engine engine) {
        this.context = activity;
        this.container = container;
        this.gameView = gameView;
        this.engine = engine;
        this.inputMethodManager = (InputMethodManager) activity.getSystemService(Context.INPUT_METHOD_SERVICE);
        this.proxy = new Proxy();
        container.addView(proxy, new FrameLayout.LayoutParams(1, 1));
        Log.i(TAG, "keyboard proxy installed (API " + Build.VERSION.SDK_INT + ")");
    }

    /** Show or hide the keyboard to match the engine's answer for this frame. */
    void update() {
        int[] area = engine.caretArea();
        if (area == null) {
            if (keyboardWanted) {
                Log.i(TAG, "no focused editbox; hiding keyboard");
            }
            lastCaretArea = null;
            keyboardWanted = false;
            if (!proxy.hasFocus()) {
                resetCaretPan();
                return;
            }
            showAttempts = 0;
            endComposing();
            if (proxy.getWindowToken() != null) {
                inputMethodManager.hideSoftInputFromWindow(proxy.getWindowToken(), 0);
            }
            proxy.clearFocus();
            gameView.requestFocus();
            resetCaretPan();
            return;
        }
        if (!Arrays.equals(area, lastCaretArea)) {
            boolean newSession = !keyboardWanted
                    || (lastCaretArea != null
                        && Math.abs(lastCaretArea[1] - area[1]) > CARET_ROW_TOLERANCE_PX);
            lastCaretArea = area;
            layoutProxy(area);
            if (newSession) {
                // Another field (or the first one this scene shows) took focus: start a
                // fresh IME session at the new caret. A caret that merely advanced
                // because text was typed must not end the composition in progress.
                endComposing();
                proxy.resetForNewSession();
                showAttempts = 0;
                Log.i(TAG, "caret " + Arrays.toString(area) + "; keyboard wanted");
            }
        }
        keyboardWanted = true;
        if (!proxy.hasFocus()) {
            // A tap that advances the game hands focus back to the game view,
            // and the IME only delivers text to the view that owns focus.
            proxy.requestFocus();
        }
        requestKeyboardShow();
        keepCaretVisible(area);
    }

    /** The host stops pumping frames in the background; forget the keyboard state. */
    void reset() {
        endComposing();
        keyboardWanted = false;
        showAttempts = 0;
    }

    /**
     * The keyboard overlays the game window ({@code adjustNothing} keeps the view
     * a constant size), and shrinking the game to fit above it makes the scene
     * unreadable. So slide the game up only as far as the caret needs, the way
     * adjustPan would: the row being typed into clears the keyboard and the rest of
     * the screen keeps its size.
     */
    private void keepCaretVisible(int[] area) {
        int height = container.getHeight();
        if (height <= 0) {
            return;
        }
        int imeInset = measureImeInset();
        int clearance = (int) (CARET_CLEARANCE_DP * container.getResources().getDisplayMetrics().density);
        int caretBottom = area[1] + area[3] + clearance;
        int shift = Math.max(0, caretBottom - (height - imeInset));
        float target = -shift;
        if (container.getTranslationY() != target) {
            container.setTranslationY(target);
            Log.i(TAG, "game panned up by " + shift + "px (ime inset " + imeInset + ")");
        }
    }

    /** Put the game back at full height once nothing needs the keyboard. */
    private void resetCaretPan() {
        if (container.getTranslationY() != 0f) {
            container.setTranslationY(0f);
            Log.i(TAG, "game pan released");
        }
    }

    /** Bottom inset the IME window currently occupies, 0 when it cannot be read. */
    private int measureImeInset() {
        View decor = container.getRootView();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            WindowInsetsCompat insets = ViewCompat.getRootWindowInsets(decor);
            return insets == null ? 0 : insets.getInsets(WindowInsetsCompat.Type.ime()).bottom;
        }
        // Pre-R has no IME inset type: the visible display frame stops shrinking at
        // the bottom bar once the keyboard is up.
        Rect frame = new Rect();
        decor.getWindowVisibleDisplayFrame(frame);
        return Math.max(0, decor.getHeight() - frame.bottom);
    }

    private void requestKeyboardShow() {
        if (isImeVisible()) {
            if (showAttempts > 0) {
                Log.i(TAG, "keyboard up after " + showAttempts + " attempt(s)");
            }
            showAttempts = 0;
            return;
        }
        if (showAttempts >= SHOW_MAX_ATTEMPTS) {
            return;
        }
        long now = SystemClock.uptimeMillis();
        if (now - lastShowAttemptMs < SHOW_RETRY_MS) {
            return;
        }
        lastShowAttemptMs = now;
        showAttempts += 1;
        // SHOW_IMPLICIT means "the app, not the user, asked for this", and IMEs are
        // allowed to ignore it. Once a plain request has been refused a few times,
        // insist on the player's behalf.
        int flags = showAttempts > 2
                ? InputMethodManager.SHOW_FORCED
                : InputMethodManager.SHOW_IMPLICIT;
        boolean accepted = inputMethodManager.showSoftInput(proxy, flags);
        Log.i(TAG, "showSoftInput attempt " + showAttempts
                + " flags=" + flags + " accepted=" + accepted
                + " accepting=" + inputMethodManager.isAcceptingText());
    }

    /**
     * True while the IME window is actually on screen. {@code isAcceptingText()}
     * cannot answer this, and the retry loop has to know when it has succeeded.
     */
    private boolean isImeVisible() {
        View decor = container.getRootView();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            WindowInsetsCompat insets = ViewCompat.getRootWindowInsets(decor);
            return insets != null && insets.isVisible(WindowInsetsCompat.Type.ime());
        }
        Rect frame = new Rect();
        decor.getWindowVisibleDisplayFrame(frame);
        int height = decor.getHeight();
        return height > 0 && frame.bottom < height;
    }

    private void layoutProxy(int[] area) {
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) proxy.getLayoutParams();
        lp.leftMargin = Math.max(0, area[0]);
        lp.topMargin = Math.max(0, area[1]);
        proxy.setLayoutParams(lp);
    }

    /** Tell the engine that an in-composition (pre-edit) string ended or was cancelled. */
    private void endComposing() {
        lastComposingText = "";
        if (composing) {
            composing = false;
            engine.preeditText(null, -1, -1);
        }
    }

    /** Composition text changed: forward it so the engine can draw it inside its field. */
    private void onPreedit(String text) {
        if (text == null || text.isEmpty()) {
            endComposing();
            return;
        }
        composing = true;
        lastComposingText = text;
        int n = text.codePointCount(0, text.length());
        engine.preeditText(text, n, n);
    }

    /** Text the host should let the IME see before the caret. */
    private String textBeforeCaret() {
        String text = engine.textBeforeCaret();
        return text.isEmpty() ? forwardedText : text;
    }

    private void commit(String text) {
        forwardedText += text;
        engine.commitText(text);
    }

    private void backspace() {
        if (!forwardedText.isEmpty()) {
            forwardedText = forwardedText.substring(0, forwardedText.length() - 1);
        }
        engine.sendBackspace();
    }

    /** Text the IME settled (converted). Control characters are never part of the text. */
    private void onCommit(String text) {
        StringBuilder cleaned = new StringBuilder(text.length());
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            if (!Character.isISOControl(c)) {
                cleaned.append(c);
            }
        }
        endComposing();
        if (cleaned.length() > 0) {
            commit(cleaned.toString());
        }
    }

    /**
     * The invisible text-editing anchor. It never displays or holds text: the
     * engine owns the field content, so the input connection forwards every
     * commit, composition and deletion instead of editing locally. Touches are
     * passed through so the anchor cannot eat the game's own clicks.
     */
    private final class Proxy extends EditText {

        Proxy() {
            super(context);
            setFocusable(true);
            setFocusableInTouchMode(true);
            setClickable(false);
            setLongClickable(false);
            setInputType(InputType.TYPE_CLASS_TEXT);
            setImeOptions(EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN);
            setSingleLine(true);
            setCursorVisible(false);
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 1f);
            setTextColor(Color.TRANSPARENT);
            setBackgroundColor(Color.TRANSPARENT);
            setHighlightColor(Color.TRANSPARENT);
        }

        void resetForNewSession() {
            setText("");
            forwardedText = "";
        }

        /**
         * A hardware keyboard talks to the focused view, not to the input
         * connection, so these keys would land in this anchor's invisible local
         * text. Forward them to the engine instead, the way the IME's own keys
         * are forwarded.
         */
        @Override
        public boolean dispatchKeyEvent(KeyEvent event) {
            if (event.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            switch (event.getKeyCode()) {
                case KeyEvent.KEYCODE_DEL:
                    SoftKeyboardHost.this.backspace();
                    return true;
                case KeyEvent.KEYCODE_ENTER:
                case KeyEvent.KEYCODE_NUMPAD_ENTER:
                    engine.sendEnter();
                    return true;
                default:
                    break;
            }
            int c = event.getUnicodeChar();
            if (c > 0 && !event.isCtrlPressed() && !event.isAltPressed()) {
                commit(new String(Character.toChars(c)));
            }
            return true;
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            return false;
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
            outAttrs.inputType = InputType.TYPE_CLASS_TEXT;
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN;
            return new Connection();
        }
    }

    /**
     * Captures the paths IMEs use to deliver text (Japanese kana-kanji
     * conversion included) and routes them to the engine. The anchor's editable
     * stays empty by design, so nothing is ever inserted locally and there is no
     * second copy of the text to keep in sync.
     */
    private final class Connection extends BaseInputConnection {

        Connection() {
            super(proxy, true);
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            onCommit(text == null ? "" : text.toString());
            return true;
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            onPreedit(text == null ? "" : text.toString());
            return true;
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            // No local text to compose over.
            return true;
        }

        @Override
        public boolean finishComposingText() {
            // Most IMEs settle a conversion through commitText first (which
            // clears the composing flag). A finish with the composition still
            // open means that settled text is the composing string itself.
            if (composing && !lastComposingText.isEmpty()) {
                onCommit(lastComposingText);
            } else {
                endComposing();
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            if (composing) {
                // Backspace inside a conversion belongs to the IME; the shortened
                // composition arrives with the next setComposingText.
                return true;
            }
            if (beforeLength > 0 || afterLength > 0) {
                SoftKeyboardHost.this.backspace();
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            // BaseInputConnection would edit the anchor's own (empty) text here,
            // and IMEs that work in code points never fall back to
            // deleteSurroundingText.
            return deleteSurroundingText(beforeLength, afterLength);
        }

        @Override
        public CharSequence getTextBeforeCursor(int length, int flags) {
            String text = textBeforeCaret();
            int start = Math.max(0, text.length() - length);
            return text.substring(start);
        }

        @Override
        public CharSequence getTextAfterCursor(int length, int flags) {
            return "";
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event.getAction() == KeyEvent.ACTION_DOWN) {
                switch (event.getKeyCode()) {
                    case KeyEvent.KEYCODE_DEL:
                        if (!composing) {
                            SoftKeyboardHost.this.backspace();
                        }
                        break;
                    case KeyEvent.KEYCODE_ENTER:
                    case KeyEvent.KEYCODE_NUMPAD_ENTER:
                        if (composing) {
                            endComposing();
                        }
                        engine.sendEnter();
                        break;
                    default:
                        break;
                }
            }
            // Never let the key also reach the (empty) local editor.
            return true;
        }

        @Override
        public boolean performEditorAction(int actionCode) {
            if (actionCode == EditorInfo.IME_ACTION_NONE
                    || actionCode == EditorInfo.IME_ACTION_UNSPECIFIED
                    || actionCode == EditorInfo.IME_ACTION_GO
                    || actionCode == EditorInfo.IME_ACTION_SEARCH
                    || actionCode == EditorInfo.IME_ACTION_SEND
                    || actionCode == EditorInfo.IME_ACTION_NEXT
                    || actionCode == EditorInfo.IME_ACTION_DONE
                    || actionCode == EditorInfo.IME_ACTION_PREVIOUS) {
                endComposing();
                engine.sendEnter();
            }
            return true;
        }

        @Override
        public boolean clearMetaKeyStates(int states) {
            return true;
        }
    }
}
