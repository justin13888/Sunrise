import { taskStateGlyph } from "@sunrise/ui";
import { useEffect, useRef, useState } from "react";
import { t } from "./i18n";
import { PassphraseSettings } from "./PassphraseSettings";
import { ServerSettings } from "./ServerSettings";
import { UnlockScreen } from "./UnlockScreen";
import {
    type CoreApi,
    effectiveTaskState,
    loadVault,
    type Task,
    type Vault,
} from "./wasm";

export function App() {
    // `null` until the worker has said whether the vault is open, which a
    // vault held by another tab puts off until that tab closes.
    const [vault, setVault] = useState<Vault | null>(null);
    const [settingsOpen, setSettingsOpen] = useState(false);
    const heading = useRef<HTMLHeadingElement>(null);

    useEffect(() => {
        loadVault().then(setVault, (e) =>
            setVault({
                kind: "unavailable",
                cause: "failed",
                reason: String(e),
            }),
        );
    }, []);

    return (
        <main
            style={{ fontFamily: "system-ui", padding: 16, maxInlineSize: 720 }}
            aria-busy={vault === null}
        >
            <header
                style={{
                    display: "flex",
                    alignItems: "baseline",
                    justifyContent: "space-between",
                    gap: 8,
                }}
            >
                <h1 ref={heading} tabIndex={-1} style={{ outline: "none" }}>
                    {settingsOpen ? t.web.settings.title() : t.web.app.title()}
                </h1>
                <button
                    type="button"
                    aria-expanded={settingsOpen}
                    onClick={() => setSettingsOpen((open) => !open)}
                >
                    {settingsOpen
                        ? t.web.settings.done()
                        : t.web.app.openSettings()}
                </button>
            </header>
            {settingsOpen ? (
                <>
                    {vault?.kind === "open" && (
                        <PassphraseSettings
                            vault={vault}
                            onProtection={(protection) =>
                                setVault({ ...vault, protection })
                            }
                        />
                    )}
                    <ServerSettings />
                </>
            ) : (
                <VaultView
                    vault={vault}
                    onSetPassphrase={() => {
                        setSettingsOpen(true);
                        // The button that had the focus is gone.
                        heading.current?.focus();
                    }}
                    onOpen={(opened) => {
                        setVault(opened);
                        // The field that had the focus is gone.
                        heading.current?.focus();
                    }}
                />
            )}
        </main>
    );
}

const unavailableText = {
    failed: t.web.vault.unavailable,
    keyless: t.web.vault.unavailableKeyless,
    refused: t.web.vault.unavailableRefused,
};

function VaultView({
    vault,
    onSetPassphrase,
    onOpen,
}: {
    vault: Vault | null;
    onSetPassphrase: () => void;
    onOpen: (vault: Vault) => void;
}) {
    const text = t.web.vault;
    switch (vault?.kind) {
        case undefined:
            return null;
        case "locked":
            return <UnlockScreen vault={vault} onOpen={onOpen} />;
        case "unavailable":
            return (
                <section role="alert">
                    <h2>{text.unavailableHeading()}</h2>
                    <p>{unavailableText[vault.cause]()}</p>
                    <p style={{ opacity: 0.75 }}>
                        {text.unavailableReason({ reason: vault.reason })}
                    </p>
                </section>
            );
        case "stub":
            return (
                <>
                    <p>{text.unprotectedStub()}</p>
                    <TodayList core={vault.core} />
                </>
            );
        case "open":
            return (
                <>
                    {vault.protection === "none" && (
                        <>
                            <p>{text.unprotected()}</p>
                            <button type="button" onClick={onSetPassphrase}>
                                {text.setPassphrase()}
                            </button>
                        </>
                    )}
                    {vault.protection === "incomplete" && (
                        <p role="alert">{text.incomplete()}</p>
                    )}
                    <TodayList core={vault.core} />
                </>
            );
    }
}

function TodayList({ core }: { core: CoreApi }) {
    const [tasks, setTasks] = useState<Task[]>([]);
    const [error, setError] = useState<string | null>(null);

    useEffect(() => {
        core.queryToday().then(setTasks, (e) => setError(String(e)));
    }, [core]);

    if (error) {
        return (
            <p style={{ color: "tomato" }}>
                {t.web.app.listFailed({ reason: error })}
            </p>
        );
    }
    return (
        <ul style={{ listStyle: "none", padding: 0 }}>
            {tasks.length === 0 ? (
                <li>{t.web.app.empty()}</li>
            ) : (
                tasks.map((task) => (
                    <li
                        key={task.id}
                        style={{ paddingBlock: 4, paddingInline: 0 }}
                    >
                        <span style={{ fontFamily: "monospace" }}>
                            {taskStateGlyph[effectiveTaskState(task.state)]}
                        </span>{" "}
                        {task.title}
                    </li>
                ))
            )}
        </ul>
    );
}
