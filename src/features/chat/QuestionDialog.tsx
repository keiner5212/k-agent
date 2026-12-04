import { useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Check, ChevronLeft, ChevronRight, Send, X } from "lucide-react";
import { GlassButton } from "@/components/GlassButton";
import { IconButton } from "@/components/IconButton";
import { useAskUserStore } from "@/lib/ask-user";
import { nextTabIndex, tabStep } from "@/lib/tab-strip";
import { invoke } from "@tauri-apps/api/core";
import { answerSummary, confirmChoiceFrom, useSessionsStore } from "@/lib/sessions";
import type { AskUserAnswerEntry, AskUserQuestion, PendingQuestionState } from "@/types/chat";

type QuestionDialogProps = {
  state: PendingQuestionState;
};

const freeTextTrimmed = (text: string): string => text.trim();

const canAdvance = (question: AskUserQuestion, entry: AskUserAnswerEntry | undefined): boolean => {
  if (entry?.skipped) return true;
  if (entry && entry.selected.length > 0) return true;
  if (entry && freeTextTrimmed(entry.freeText).length > 0 && question.allowFreeText !== false)
    return true;
  return false;
};

const isAnswered = (question: AskUserQuestion, entry: AskUserAnswerEntry | undefined): boolean => {
  if (!entry) return false;
  if (entry.selected.length > 0) return true;
  if (question.allowFreeText !== false && freeTextTrimmed(entry.freeText).length > 0) return true;
  return false;
};

export const QuestionDialog = ({ state }: QuestionDialogProps): ReactNode => {
  const { t } = useTranslation();
  const setAnswer = useAskUserStore((store) => store.setAnswer);
  const submit = useAskUserStore((store) => store.submit);
  const cancel = useAskUserStore((store) => store.cancel);
  const [activeIndex, setActiveIndex] = useState(0);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | undefined>();
  const active = state.questions[activeIndex];
  const activeEntry = state.answers.find((entry) => entry.questionId === active?.id);
  const freeTextRef = useRef<HTMLTextAreaElement>(null);
  const tabsId = useId();
  const tabKeyRef = useRef(false);

  useEffect(() => {
    const textarea = freeTextRef.current;
    const fromTabs = tabKeyRef.current;
    tabKeyRef.current = false;
    if (!textarea || fromTabs) return;
    const length = textarea.value.length;
    textarea.setSelectionRange(length, length);
    textarea.focus();
  }, [activeIndex]);

  const allAnswered = useMemo(
    () =>
      state.questions.every((question) =>
        isAnswered(
          question,
          state.answers.find((entry) => entry.questionId === question.id),
        ),
      ),
    [state.questions, state.answers],
  );

  const handleToggleOption = useCallback(
    (option: string) => {
      if (!active) return;
      const multiSelect = active.multiSelect ?? false;
      const currentSelected = activeEntry?.selected ?? [];
      const exists = currentSelected.includes(option);
      const nextSelected = multiSelect
        ? exists
          ? currentSelected.filter((item) => item !== option)
          : [...currentSelected, option]
        : exists
          ? []
          : [option];
      const nextEntry: AskUserAnswerEntry = {
        questionId: active.id,
        selected: nextSelected,
        freeText: activeEntry?.freeText ?? "",
      };
      setAnswer(state.callId, nextEntry);
    },
    [active, activeEntry, setAnswer, state.callId],
  );

  const handleFreeText = useCallback(
    (event: React.ChangeEvent<HTMLTextAreaElement>) => {
      if (!active) return;
      const nextEntry: AskUserAnswerEntry = {
        questionId: active.id,
        selected: activeEntry?.selected ?? [],
        freeText: event.target.value,
      };
      setAnswer(state.callId, nextEntry);
    },
    [active, activeEntry, setAnswer, state.callId],
  );

  const handleAdvance = useCallback(() => {
    setActiveIndex((current) => Math.min(current + 1, state.questions.length - 1));
  }, [state.questions.length]);

  const handleBack = useCallback(() => {
    setActiveIndex((current) => Math.max(current - 1, 0));
  }, []);

  const handleSubmit = useCallback(async () => {
    if (submitting) return;
    setSubmitting(true);
    setError(undefined);
    const grantForChat = (questionId: string) =>
      state.answers.some(
        (entry) =>
          entry.questionId === questionId && entry.selected.includes("Accept for this chat"),
      );
    if (state.sessionId && grantForChat("outside_confirm")) {
      useSessionsStore.getState().allowOutsideWorkspace(state.sessionId);
    }
    const summary = answerSummary(state.questions, state.answers);
    const choice = confirmChoiceFrom(state.questions, state.answers);
    const sessions = useSessionsStore.getState();
    const live =
      Boolean(state.sessionId) && sessions.sendingSessionIds.includes(state.sessionId ?? "");
    if (!live) {
      if (state.sessionId) {
        try {
          await invoke("cancel_running_task", { sessionId: state.sessionId });
        } catch {
          // Stale confirm has no running task after reload.
        }
      }
      useAskUserStore.getState().dismiss(state.callId);
      const continued = await sessions.resumeAsk(state.callId, summary, choice);
      setSubmitting(false);
      if (!continued) setError(t("chat.question.submitFailed"));
      return;
    }
    const result = await submit(state.callId);
    if (state.sessionId) void useSessionsStore.getState().refreshAllowAll(state.sessionId);
    if (result.resume) {
      if (state.sessionId) {
        try {
          await invoke("cancel_running_task", { sessionId: state.sessionId });
        } catch {
          // The waiting tool is already gone.
        }
      }
      useSessionsStore.setState((current) => ({
        sending: current.sendingSessionIds.length > 1,
        sendingSessionIds: current.sendingSessionIds.filter((id) => id !== state.sessionId),
      }));
      const continued = await useSessionsStore.getState().resumeAsk(state.callId, summary, choice);
      setSubmitting(false);
      if (!continued) setError(t("chat.question.submitFailed"));
      return;
    }
    if (!result.error) {
      useSessionsStore.getState().clearPendingAsk(state.callId);
    }
    setSubmitting(false);
    if (result.error) {
      setError(result.error);
    }
  }, [state, submit, submitting, t]);

  const handleCancel = useCallback(async () => {
    await cancel(state.callId);
  }, [cancel, state.callId]);

  if (!active) return null;
  const multiSelect = active.multiSelect ?? false;
  const allowFreeText = active.allowFreeText !== false;
  const isLast = activeIndex === state.questions.length - 1;
  const showTabs = state.questions.length > 1;

  return (
    <div className="question-dialog" aria-live="polite">
      <header className="question-dialog__header">
        <h4 className="question-dialog__title">{t("chat.question.title")}</h4>
        <IconButton
          label={t("chat.question.cancel")}
          onClick={() => {
            void handleCancel();
          }}
          disabled={submitting}
        >
          <X size={14} strokeWidth={1.5} />
        </IconButton>
      </header>
      {showTabs ? (
        <div
          className="question-dialog__tabs"
          role="tablist"
          onKeyDown={(event) => {
            const step = tabStep(event.key);
            if (step === 0) return;
            event.preventDefault();
            const next = nextTabIndex(state.questions.length, activeIndex, step, () => true);
            tabKeyRef.current = true;
            setActiveIndex(next);
            event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
          }}
        >
          {state.questions.map((question, index) => {
            const entry = state.answers.find((item) => item.questionId === question.id);
            const answered = isAnswered(question, entry);
            return (
              <button
                key={question.id}
                id={`${tabsId}-tab-${index}`}
                type="button"
                role="tab"
                aria-selected={index === activeIndex}
                aria-controls={`${tabsId}-panel`}
                tabIndex={index === activeIndex ? 0 : -1}
                className={`question-dialog__tab${index === activeIndex ? " question-dialog__tab--active" : ""}${answered ? " question-dialog__tab--done" : ""}`}
                onClick={() => setActiveIndex(index)}
              >
                <span className="question-dialog__tab-index">{index + 1}</span>
                <span className="question-dialog__tab-label">{question.header}</span>
              </button>
            );
          })}
        </div>
      ) : null}
      <div
        id={`${tabsId}-panel`}
        role="tabpanel"
        aria-labelledby={showTabs ? `${tabsId}-tab-${activeIndex}` : undefined}
        className="question-dialog__body"
      >
        <p id={`${tabsId}-question`} className="question-dialog__question">
          {active.question}
        </p>
        <ul
          className={`question-dialog__options${multiSelect ? " question-dialog__options--multi" : ""}`}
          role="group"
          aria-labelledby={`${tabsId}-question`}
        >
          {active.options.map((option) => {
            const checked = (activeEntry?.selected ?? []).includes(option.label);
            return (
              <li key={option.label} className="question-dialog__option">
                <button
                  type="button"
                  className={`question-dialog__option-button${checked ? " question-dialog__option-button--checked" : ""}`}
                  aria-pressed={checked}
                  onClick={() => handleToggleOption(option.label)}
                  disabled={submitting}
                >
                  <span className="question-dialog__option-marker" aria-hidden="true">
                    {checked ? <Check size={12} strokeWidth={2.5} /> : null}
                  </span>
                  <span className="question-dialog__option-body">
                    <span className="question-dialog__option-label">{option.label}</span>
                    {option.description ? (
                      <span className="question-dialog__option-description">
                        {option.description}
                      </span>
                    ) : null}
                    {option.preview ? (
                      <pre className="question-dialog__option-preview">{option.preview}</pre>
                    ) : null}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
        {allowFreeText ? (
          <label className="question-dialog__free-text">
            <span className="question-dialog__free-text-label">
              {t("chat.question.freeTextLabel")}
            </span>
            <textarea
              ref={freeTextRef}
              className="question-dialog__free-text-input"
              rows={3}
              value={activeEntry?.freeText ?? ""}
              onChange={handleFreeText}
              placeholder={t("chat.question.freeTextPlaceholder")}
              disabled={submitting}
            />
          </label>
        ) : null}
      </div>
      {error ? <p className="question-dialog__error">{error}</p> : null}
      <footer className="question-dialog__footer">
        {showTabs ? (
          <GlassButton
            variant="secondary"
            onClick={handleBack}
            disabled={activeIndex === 0 || submitting}
          >
            <ChevronLeft size={14} strokeWidth={2} />
            {t("chat.question.back")}
          </GlassButton>
        ) : (
          <span />
        )}
        {isLast ? (
          <GlassButton
            variant="primary"
            onClick={() => {
              void handleSubmit();
            }}
            disabled={submitting || !allAnswered}
          >
            <Send size={14} strokeWidth={2} />
            {submitting ? t("chat.question.submitting") : t("chat.question.submit")}
          </GlassButton>
        ) : (
          <GlassButton
            variant="primary"
            onClick={handleAdvance}
            disabled={submitting || !canAdvance(active, activeEntry)}
          >
            {t("chat.question.next")}
            <ChevronRight size={14} strokeWidth={2} />
          </GlassButton>
        )}
      </footer>
    </div>
  );
};
