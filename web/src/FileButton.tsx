import { createContext, useContext, useEffect, useId, useRef, useState } from "react";

/** Whether files go to the public demo, and not to a server of one's own. */
export const PublicServer = createContext(false);

/** The demo can also be started on the computer that shows it. */
export const isRemote = () => !/^(localhost|127(\.\d+){3}|\[::1\])$/.test(location.hostname);

const AGREED = "klinx-public-server";
let agreed = false;

function hasAgreed() {
  try {
    return agreed || sessionStorage.getItem(AGREED) === "yes";
  } catch {
    // A browser can forbid storage. The answer then lasts until the page is left.
    return agreed;
  }
}

function agree() {
  agreed = true;
  try {
    sessionStorage.setItem(AGREED, "yes");
  } catch {
    // See above.
  }
}

/** The one way to choose files. On a public server it always says beside the
 * button where they go. It asks once for each browser tab, and takes none
 * before the person agrees. */
export function FileButton({ label, primary, multiple, onFiles }: { label: string; primary?: boolean; multiple?: boolean; onFiles: (files: File[]) => void }) {
  const isPublic = useContext(PublicServer);
  const input = useRef<HTMLInputElement>(null);
  const note = useId();
  const [asking, setAsking] = useState(false);
  const refused = () => isPublic && !hasAgreed();
  return (
    <>
      <label className={primary ? "button primary" : "button"}>
        {label}
        <input
          ref={input}
          type="file"
          aria-describedby={isPublic ? note : undefined}
          multiple={multiple}
          className="visually-hidden"
          onClick={(e) => {
            if (!refused()) return;
            e.preventDefault();
            setAsking(true);
          }}
          onChange={(e) => {
            const files = [...(e.target.files ?? [])];
            // The same file can be chosen again after it was corrected.
            e.target.value = "";
            // A file dropped on the button comes without a click.
            if (refused()) setAsking(true);
            else onFiles(files);
          }}
        />
      </label>
      {isPublic && (
        <span id={note} className="hint file-note">
          Files are sent to a server run by Rustpunk. Do not use personal, customer or confidential data.
        </span>
      )}
      {asking && (
        <Notice
          onClose={() => setAsking(false)}
          onAgree={() => {
            agree();
            setAsking(false);
            input.current?.focus();
            input.current?.click();
          }}
        />
      )}
    </>
  );
}

function Notice({ onAgree, onClose }: { onAgree: () => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [ticked, setTicked] = useState(false);
  useEffect(() => dialog.current?.showModal(), []);
  return (
    <dialog
      ref={dialog}
      aria-labelledby="file-notice"
      onClose={(e) => {
        // It can stand in another dialog, which stays open.
        e.stopPropagation();
        onClose();
      }}
    >
      <h2 id="file-notice">Your file will leave this computer</h2>
      <p>
        <strong>This is a public demo. The files you choose are sent to a server run by Rustpunk, which tests the pipeline with them.</strong>
      </p>
      <p>The server deletes the files when the test ends. The results contain your records. They stay in its memory until about 30 minutes after you last look at them.</p>
      <p>Do not use personal, customer or confidential data, or data that your company does not allow you to share.</p>
      <label className="agree">
        <input type="checkbox" checked={ticked} onChange={(e) => setTicked(e.target.checked)} />
        <span>I have read this. I will only use sample data that I am allowed to share.</span>
      </label>
      <div className="row">
        <button
          className="primary"
          disabled={!ticked}
          onClick={() => {
            // While it is open, nothing behind it can take the focus.
            dialog.current?.close();
            onAgree();
          }}
        >
          Continue
        </button>
        <button onClick={() => dialog.current?.close()}>Cancel</button>
      </div>
    </dialog>
  );
}
