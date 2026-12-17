"""Vinted registration declared with python-statemachine StateChart."""
import re
import secrets
import string
import time
from dataclasses import dataclass, field, asdict, replace
from types import SimpleNamespace
from threading import Event as ThreadEvent
from statemachine import StateChart, State
from statemachine.orderedset import OrderedSet
from statemachine.contrib.timeout import timeout
from zxtouch.interaction import Interaction
from zxtouch import AppStateCheckError
from . import BUNDLE_ID
from .checkpoint import Checkpoint, CheckpointError
from .pages import PageError
from .ip_history import IPHistory
from .registration_actions import RegistrationActions, RegistrationActionError, CODE_WAIT_SECONDS


def prepare_username(value):
    if (not isinstance(value,str) or len(value)<3 or not value.isascii() or not value[0].islower()
            or any(c not in string.ascii_lowercase+string.digits+"._" for c in value)):
        raise ValueError("Expected a lowercase ASCII nickname")
    if len(value)>20:
        match=re.search(r"[0-9]+$",value)
        suffix=match.group() if match else ""
        room=20-len(suffix)
        if room<1: raise ValueError("Nickname suffix leaves no room for its English prefix")
        prefix=value[:-len(suffix)] if suffix else value
        value=prefix[:room]+suffix
    return value


@dataclass(frozen=True)
class RegistrationInputs:
    email: str = field(repr=False)
    username: str
    code_url: str = field(repr=False)
    change_url: str = field(repr=False)
    password: str | None = field(default=None, repr=False)
    phone: str | None = field(default=None, repr=False)
    previous_ip: str | None = field(default=None, repr=False)
    prepared_environment: bool = False
    skip_ip_rotation: bool = False

    def __post_init__(self):
        object.__setattr__(self,"username",prepare_username(self.username))
        if self.password is None:
            while True:
                value="".join(secrets.choice(string.ascii_letters+string.digits) for _ in range(8))
                if any(c.isalpha() for c in value) and any(c.isdigit() for c in value): break
            object.__setattr__(self,"password",value)
        self.validate()

    def validate(self):
        if not isinstance(self.email,str) or "@" not in self.email or any(c.isspace() for c in self.email):
            raise ValueError("Expected registration email")
        name=self.username
        if (not isinstance(name,str) or not 3<=len(name)<=20 or prepare_username(name)!=name
                or name.casefold() in (self.email.casefold(),self.email.split("@",1)[0].casefold())):
            raise ValueError("Expected a prepared nickname of3–20 characters, different from the email")
        if (not isinstance(self.password,str) or len(self.password)!=8
                or any(c not in string.ascii_letters+string.digits for c in self.password)
                or not any(c.isalpha() for c in self.password) or not any(c.isdigit() for c in self.password)):
            raise ValueError("Registration password must contain8 ASCII letters/digits including both")


# State values remain stable checkpoint identifiers; the library owns all routing.
BUDGETS = {"prepare_check":600,"prepare_resetwait":600,"prepare_ipbaseline":30,
           "register_launch":200,
           "prepare_ipsubmit":125,"prepare_ipwait":180,"verify_fetch":CODE_WAIT_SECONDS,
           "backup_check":600,"backup_wait":60,"discard_check":600,"discard_wait":600}


CODE_INITIAL_WAIT = 10.
RECOVERY_WAIT = 2.
RESET_SETTLE_WAIT = 3.
INPUT_FOCUS_WAIT = 2.
READ_ONLY_QUERY_PHASES={"prepare_check","prepare_ipbaseline","prepare_ipwait",
    "backup_check","discard_check","prepare_resetretry","prepare_resetwait",
    "prepare_resetsettle","backup_wait","discard_wait"}
READ_ONLY_QUERY_ERRORS={"stage_timeout","timeout","OperationTimeout","AppStateTimeout",
                       "network_unavailable","network_error","device_unreachable","device_query_failed",
                       "tls_error","invalid_response","ip_wait_timeout"}
TRANSIENT_OCR_ERRORS={"checkbox_text_not_unique","target_not_unique","checkbox_obscured",
    "blur_target_unavailable","target_obscured","input_focus_target_unavailable",
    "expected_form_missing","submit_button_obscured","verify_button_obscured"}


class ResetSettleDelay:
    def run(self,ctx):
        operation_id=ctx.machine.data["reset_operation_id"]
        remaining=max(.001,ctx.machine.data["reset_not_before"]-time.time())
        timeout(remaining).run(ctx)
        return None if ctx.cancelled.is_set() else operation_id


class InputFocusDelay:
    def run(self,ctx):
        revision=ctx.machine.data["focus_revision"]
        timeout(INPUT_FOCUS_WAIT).run(ctx)
        return None if ctx.cancelled.is_set() else revision


class InitialCodeDelay:
    def run(self,ctx):
        remaining=max(.001,ctx.machine.data["code_not_before"]-time.time())
        return timeout(remaining,on="code_wait_elapsed").run(ctx)


class StageTimeout:
    """Adapt the persisted stage budget to the library's native cancellable timer."""
    def run(self, ctx):
        remaining=max(.001,ctx.machine.data["deadline"]-time.time())
        return timeout(remaining,on="expired").run(ctx)


class OCRWatch:
    """Cancellable OCR input source; sends observations to the library's event queue."""
    def run(self, ctx):
        from .pages import Page
        flow=ctx.machine
        while not ctx.cancelled.is_set():
            if (flow.state=="register_launch" and
                    flow._read("foreground",lambda:flow.device.apps.foreground().get("bundle_id"))!=BUNDLE_ID):
                ctx.cancelled.wait(flow.poll_interval)
                continue
            revision=flow._ui_revision
            frame,elements=flow._ocr_snapshot()
            page=Page(frame,tuple(elements),flow.inputs.email,flow.inputs.username,revision)
            if ctx.cancelled.is_set(): return
            if revision!=flow._ui_revision:continue
            ctx.send("screen",page=page)
            ctx.cancelled.wait(flow.poll_interval)


def _state(*, initial=False, action=None, task=None):
    enter=["_entered"]+([action] if action else [])
    return State(initial=initial,enter=enter,invoke=([task,StageTimeout] if task else StageTimeout))


def _resuming(*values):
    def matches(machine): return machine.data.get("resume_state") in values
    matches.__name__="resuming_"+"_or_".join(values)
    return matches


class RegistrationFlow(RegistrationActions,StateChart):
    idle=State(initial=True,value="new",enter="_entered")

    class preparation(State.Compound):
        prepare_check=_state(initial=True,task="_preflight")
        prepare_resetsubmit=_state(action="_submit_reset")
        prepare_resetwait=_state(task="_wait_reset")
        prepare_resetretry=_state(task="_reset_retry_precheck")
        prepare_resetsettle=_state(task=ResetSettleDelay)
        prepare_ipstop=_state(action="_stop_for_ip_recovery")
        prepare_ipbaseline=_state(task="_read_baseline")
        prepare_ipsubmit=_state(action="_request_ip")
        prepare_ipwait=_state(task="_wait_ip")
        prepare_ipcheck=_state()

    class register(State.Compound):
        register_launch=_state(initial=True,action="_launch")
        register_restart=_state(task="_restart_stalled_app")
        register_welcome=_state()
        register_choice=_state(action="_open_registration")
        register_form=_state(action="_open_email")
        register_username_focus=State(enter=["_entered","_focus_username"],invoke=[InputFocusDelay,StageTimeout])
        register_username=_state(action="_fill_username")
        register_username_back=_state(action="_back_for_username_retry")
        register_email_back=_state(action="_back_for_taken_email")
        register_email_focus=State(enter=["_entered","_focus_email"],invoke=[InputFocusDelay,StageTimeout])
        register_email=_state(action="_fill_email")
        register_password_focus=State(enter=["_entered","_focus_password"],invoke=[InputFocusDelay,StageTimeout])
        register_password=_state(action="_fill_password")
        register_terms=_state(action="_accept_terms")
        register_marketing=_state(action="_disable_marketing")
        register_submitted=_state(action="_submit_form")

    class verify(State.Compound):
        verify_ready=State(initial=True,enter="_entered",invoke=[InitialCodeDelay,StageTimeout])
        verify_fetch=_state(task="_fetch_code")
        verify_codeready=_state()
        verify_focus=State(enter=["_entered","_focus_code"],invoke=[InputFocusDelay,StageTimeout])
        verify_filled=_state(action="_fill_code")
        verify_submitted=_state(action="_submit_code")


    class post(State.Compound):
        post_inspect=_state(initial=True)
        post_cookies=_state(action="_accept_cookies")
        post_tracking=_state(action="_continue_tracking")
        post_onboarding=_state(action="_close_onboarding")
        post_home=_state(action="_open_profile")
        post_profile=_state()
        post_inspect.to(post_tracking,cond="current_tracking")
        post_inspect.to(post_cookies,cond="current_cookies")
        post_inspect.to(post_onboarding,cond="current_onboarding")
        post_inspect.to(post_home,cond="current_home")
        post_inspect.to(post_profile,cond="current_profile")

    class backup(State.Compound):
        backup_check=_state(initial=True,task="_backup_precheck")
        backup_submit=_state(action="_submit_backup")
        backup_wait=_state(task="_wait_backup")

    class discard(State.Compound):
        discard_check=_state(initial=True,task="_discard_precheck")
        discard_submit=_state(action="_submit_discard")
        discard_wait=_state(task="_wait_discard")
        discard_route=_state()

    blocked=State(enter=["_entered","_stopped"])
    done=State(final=True,enter="_finished")
    discarded=State(final=True,enter="_discard_finished")

    begin=idle.to(preparation)
    done_invoke_prepare_check=(preparation.prepare_check.to(preparation.prepare_ipbaseline,cond="manual_ip_start",before="_keep_prepared")
        | preparation.prepare_check.to(register,cond="environment_prepared",before="_keep_prepared")
        | preparation.prepare_check.to(register,cond=["environment_after_discard","rotation_disabled"],before="_keep_prepared")
        | preparation.prepare_check.to(preparation.prepare_ipbaseline,cond="environment_after_discard",before="_keep_prepared")
        | preparation.prepare_check.to(preparation.prepare_resetsubmit,cond="environment_needs_reset",before="_keep_preflight"))
    reset_dispatched=preparation.prepare_resetsubmit.to(preparation.prepare_resetwait)
    done_invoke_prepare_resetwait=preparation.prepare_resetwait.to(preparation.prepare_resetsettle,before="_keep_reset")
    done_invoke_prepare_resetsettle=(
        preparation.prepare_resetsettle.to(register,cond=["reset_settled","rotation_disabled"])
        | preparation.prepare_resetsettle.to(preparation.prepare_ipbaseline,cond="reset_settled")
    )
    done_invoke_prepare_resetretry=preparation.prepare_resetretry.to(preparation.prepare_resetsubmit,before="_prepare_reset_retry")
    app_stopped=preparation.prepare_ipstop.to(preparation.prepare_ipbaseline)
    done_invoke_register_restart=register.register_restart.to(register.register_launch)
    username_back_done=register.register_username_back.to(register.register_launch)
    done_invoke_prepare_ipbaseline=preparation.prepare_ipbaseline.to(preparation.prepare_ipsubmit,before="_keep_baseline")
    ip_dispatched=preparation.prepare_ipsubmit.to(preparation.prepare_ipwait)
    done_invoke_prepare_ipwait=preparation.prepare_ipwait.to(preparation.prepare_ipcheck,before="_keep_ip")
    preparation.prepare_ipcheck.to(register,cond="ip_is_new")
    preparation.prepare_ipcheck.to(preparation.prepare_ipsubmit,cond="ip_is_repeated",before="_renew_ip_request")
    done_invoke_register_username_focus=register.register_username_focus.to(register.register_username,cond="_focus_timer_ready")
    done_invoke_register_email_focus=register.register_email_focus.to(register.register_email,cond="_focus_timer_ready")
    done_invoke_register_password_focus=register.register_password_focus.to(register.register_password,cond="_focus_timer_ready")
    done_invoke_verify_focus=verify.verify_focus.to(verify.verify_filled,cond="_focus_timer_ready")
    code_wait_elapsed=verify.verify_ready.to(verify.verify_fetch,cond="_code_delay_elapsed")
    done_invoke_verify_fetch=verify.verify_fetch.to(verify.verify_codeready,before="_keep_code")
    done_invoke_backup_check=backup.backup_check.to(backup.backup_submit)
    backup_dispatched=backup.backup_submit.to(backup.backup_wait)
    done_invoke_backup_wait=backup.backup_wait.to(done,before="_keep_backup")
    done_invoke_discard_check=discard.discard_check.to(discard.discard_submit)
    discard_dispatched=discard.discard_submit.to(discard.discard_wait)
    done_invoke_discard_wait=discard.discard_wait.to(discard.discard_route,before="_keep_discard")
    discard.discard_route.to(register,cond=["reuse_discarded_email","rotation_disabled"],before="_prepare_email_retry")
    discard.discard_route.to(preparation.prepare_ipbaseline,cond="reuse_discarded_email",before="_prepare_email_retry")
    discard.discard_route.to(discarded,unless="reuse_discarded_email")

    # A fresh observation is required before every new input action.
    screen=(
        register.to(None,cond="page_action_ready",before="_capture_page",on="_handle_page_action")
        | verify.to(None,cond="page_action_ready",before="_capture_page",on="_handle_page_action")
        | post.to(None,cond="page_action_ready",before="_capture_page",on="_handle_page_action")
        | register.to(None,cond="page_action_confirmed",before="_capture_page")
        | verify.to(None,cond="page_action_confirmed",before="_capture_page")
        | post.to(None,cond="page_action_confirmed",before="_capture_page")
        | register.to(blocked,cond="page_human_verification",before=["_capture_page","_pause_for_human_verification"])
        | verify.to(blocked,cond="page_human_verification",before=["_capture_page","_pause_for_human_verification"])
        | post.to(blocked,cond="page_human_verification",before=["_capture_page","_pause_for_human_verification"])
        | register.to(register.register_username_back,cond="can_retry_username",before="_capture_page")
        | register.register_launch.to(discard,cond="failed_round_welcome",before=["_capture_page","_begin_discard_policy"])
        | post.to(discard,cond="failed_round_welcome",before=["_capture_page","_begin_discard_policy"])
        | register.to(discard,cond="page_requires_discard",before=["_capture_page","_begin_discard_policy"])
        | verify.to(discard,cond="page_requires_discard",before=["_capture_page","_begin_discard_policy"])
        | post.to(discard,cond="page_requires_discard",before=["_capture_page","_begin_discard_policy"])
        | register.to(verify,cond="late_form_verification",before="_capture_page")
        | register.register_launch.to(register.register_welcome,cond="page_welcome",before=["_capture_page","_restart_form_after_ip"])
        | register.register_launch.to(register.register_form,cond="page_email_choice",before="_capture_page")
        | register.register_launch.to(verify.verify_submitted,cond="recovered_code_submitted",before=["_capture_page","_continue_after_ip"])
        | register.register_launch.to(verify.verify_filled,cond="recovered_code_filled",before=["_capture_page","_continue_after_ip"])
        | register.register_launch.to(verify,cond="recovered_verification",before=["_capture_page","_continue_after_ip"])
        | register.register_launch.to(verify,cond="page_verification",before="_capture_page")
        | register.register_launch.to(post,cond="recovered_post",before=["_capture_page","_continue_after_ip"])
        | register.register_launch.to(register.register_username_focus,cond="recovered_empty_form",before=["_capture_page","_continue_after_ip"])
        | register.register_launch.to(register.register_username,cond="recovered_form",before=["_capture_page","_continue_after_ip"])
        | register.register_welcome.to(register.register_choice,cond="page_welcome",before="_capture_page")
        | register.register_choice.to(register.register_form,cond="page_email_choice",before="_capture_page")
        | register.register_form.to(register.register_username_focus,cond="page_form",before="_capture_page")
        | register.register_username.to(register.register_email_focus,cond="username_visible",before="_capture_page")
        | register.register_username.to(register.register_username_focus,cond="username_still_empty",before=["_capture_page","_prepare_empty_username"])
        | register.register_email.to(register.register_password_focus,cond="email_visible",before="_capture_page")
        | register.register_email.to(register.register_email_focus,cond="email_still_empty",before=["_capture_page","_prepare_empty_email"])
        | register.register_password.to(register.register_terms,cond="password_confirmed",before="_capture_page")
        | register.register_terms.to(register.register_marketing,cond="terms_confirmed",before="_capture_page")
        | register.register_marketing.to(register.register_submitted,cond="form_confirmed",before="_capture_page")
        | register.register_submitted.to(verify,cond="page_verification",before="_capture_page")
        | register.register_submitted.to(post,cond="page_post",before="_capture_page")
        | register.to(register.register_email_back,cond="page_email_taken",before="_capture_page")
        | register.register_email_back.to(blocked,cond="registration_entry_visible",before="_email_taken_after_back")
        | register.register_submitted.to(blocked,cond="_expired",before="_timeout_failure")
        | register.register_submitted.to(None,cond="retry_submit_ready",before="_capture_page",on="_retry_submit")
        | verify.verify_ready.to(discard,cond="code_wait_expired",before="_discard_missing_code")
        | verify.verify_ready.to(verify.verify_fetch,cond="_code_delay_elapsed",before="_capture_page")
        | verify.to(post,cond="page_post",before="_capture_page")
        | verify.verify_codeready.to(verify.verify_focus,cond="code_ready",before="_capture_page")
        | verify.verify_filled.to(verify.verify_focus,cond="code_still_empty",before=["_capture_page","_prepare_empty_code"])
        | verify.verify_filled.to(None,cond="code_menu_visible",before="_capture_page",on="_dismiss_code_menu")
        | verify.verify_filled.to(verify.verify_submitted,cond="code_visible",before="_capture_page")
        | verify.verify_submitted.to(None,cond="retry_code_submit_ready",before="_capture_page",on="_retry_code_submit")
        | post.post_tracking.to(post.post_inspect,cond="left_tracking",before="_capture_page")
        | post.post_cookies.to(post.post_inspect,cond="left_cookies",before="_capture_page")
        | post.post_onboarding.to(post.post_inspect,cond="left_onboarding",before="_capture_page")
        | post.post_home.to(post.post_inspect,cond="left_home",before="_capture_page")
        | post.post_onboarding.to(None,cond="retry_onboarding",before="_capture_page",on="_close_onboarding")
        | register.register_terms.to(None,cond="need_terms",before="_capture_page",on="_accept_terms")
        | register.register_marketing.to(None,cond="need_marketing",before="_capture_page",on="_disable_marketing")
        | register.to(blocked,cond="page_rejected",before="_page_failure")
        | verify.to(blocked,cond="page_rejected",before="_page_failure")
        | post.to(blocked,cond="page_rejected",before="_page_failure")
        | register.to(None,cond="save_popup_ready",before="_capture_page",on="_dismiss_save")
        | verify.to(None,cond="save_popup_ready",before="_capture_page",on="_dismiss_save")
        | post.to(None,cond="save_popup_ready",before="_capture_page",on="_dismiss_save")
        | register.to(None,cond="field_menu_visible",before="_capture_page",on="_dismiss_field_menu")
        | register.to(None,before="_capture_page")
        | verify.to(None,before="_capture_page")
        | post.to(None,before="_capture_page")
    )
    for _screen_transition in screen:
        _screen_transition.cond.add("_fresh_screen")
    del _screen_transition

    post.post_profile.to(backup)

    refocus=(register.register_username_focus.to.itself()
             | register.register_email_focus.to.itself()
             | register.register_password_focus.to.itself()
             | verify.verify_focus.to.itself())

    focus_input=(register.register_username.to(register.register_username_focus)
                 | register.register_email.to(register.register_email_focus)
                 | register.register_password.to(register.register_password_focus)
                 | verify.verify_filled.to(verify.verify_focus))

    # Library error events handle both entry actions and background task exceptions.
    error_execution=(register.to(discard,cond="phone_required_error",before="_begin_discard_policy")
        | verify.to(discard,cond="code_wait_expired",before="_discard_missing_code")
        | verify.to(discard,cond="phone_required_error",before="_begin_discard_policy")
        | post.to(discard,cond="phone_required_error",before="_begin_discard_policy")
        | idle.to(blocked,before="_record_error")
        | preparation.to(blocked,before="_record_error") | register.to(blocked,before="_record_error")
        | verify.to(blocked,before="_record_error") | post.to(blocked,before="_record_error")
        | backup.to(blocked,before="_record_error")
        | discard.to(blocked,before="_record_error")
        | blocked.to.itself(cond="_retry_blocked_error",before="_record_error")
        | blocked.to(None,on="_record_blocked_error"))
    expired=(register.register_launch.to(register.register_restart,cond="launch_restart_due")
        | preparation.to(blocked,cond="_expired",before="_timeout_failure")
        | register.to(blocked,cond="_expired",before="_timeout_failure")
        | verify.to(discard,cond="code_wait_expired",before="_discard_missing_code")
        | verify.to(blocked,cond="_expired",before="_timeout_failure")
        | post.to(blocked,cond="_expired",before="_timeout_failure")
        | backup.to(blocked,cond="_expired",before="_timeout_failure"))
    expired |= discard.to(blocked,cond="_expired",before="_timeout_failure")
    suspend=(preparation.to(blocked,before="_interrupted") | register.to(blocked,before="_interrupted")
        | verify.to(blocked,before="_interrupted") | post.to(blocked,before="_interrupted")
        | backup.to(blocked,before="_interrupted"))
    suspend |= discard.to(blocked,before="_interrupted")

    # Resume routes are part of the declared graph. No restore callback resends a mutation.
    resume=(
        blocked.to(discard.discard_check,cond=_resuming("discard_check"),before="_resume_guard")
        | blocked.to(discard.discard_wait,cond="resume_discard",before="_resume_guard")
        | blocked.to(discard.discard_route,cond=_resuming("discard_route"),before="_resume_guard")
        | blocked.to(preparation.prepare_check,cond=_resuming("prepare_check"),before="_resume_guard")
        | blocked.to(preparation.prepare_ipstop,cond=_resuming("prepare_ipstop"),before="_resume_guard")
        | blocked.to(preparation.prepare_resetsubmit,cond="resume_recovered_reset",before="_resume_guard")
        | blocked.to(preparation.prepare_resetretry,cond="resume_failed_reset",before="_resume_guard")
        | blocked.to(preparation.prepare_resetretry,cond=_resuming("prepare_resetretry"),before="_resume_guard")
        | blocked.to(preparation.prepare_resetwait,cond="resume_reset",before="_resume_guard")
        | blocked.to(preparation.prepare_resetsettle,cond=_resuming("prepare_resetsettle"),before="_resume_guard")
        | blocked.to(preparation.prepare_ipbaseline,cond=_resuming("prepare_ipbaseline"),before="_resume_guard")
        | blocked.to(preparation.prepare_ipwait,cond="resume_ip",before="_resume_guard")
        | blocked.to(preparation.prepare_ipcheck,cond=_resuming("prepare_ipcheck"),before="_resume_guard")
        | blocked.to(register.register_launch,cond="resume_launch",before="_resume_guard")
        | blocked.to(register.register_restart,cond=_resuming("register_restart"),before="_resume_guard")
        | blocked.to(register.register_username_back,cond="resume_username_retry",before="_resume_guard")
        | blocked.to(register.register_email_back,cond="resume_email_back",before="_resume_guard")
        | blocked.to(register.register_welcome,cond=_resuming("register_welcome"),before="_resume_guard")
        | blocked.to(register.register_choice,cond=_resuming("register_choice"),before="_resume_guard")
        | blocked.to(register.register_form,cond=_resuming("register_form"),before="_resume_guard")
        | blocked.to(register.register_username_focus,cond="resume_username_focus",before="_resume_guard")
        | blocked.to(register.register_username,cond=_resuming("register_username"),before="_resume_guard")
        | blocked.to(register.register_email_focus,cond="resume_email_focus",before="_resume_guard")
        | blocked.to(register.register_email,cond=_resuming("register_email"),before="_resume_guard")
        | blocked.to(register.register_password_focus,cond="resume_password_focus",before="_resume_guard")
        | blocked.to(register.register_password,cond=_resuming("register_password"),before="_resume_guard")
        | blocked.to(register.register_terms,cond=_resuming("register_terms"),before="_resume_guard")
        | blocked.to(register.register_marketing,cond=_resuming("register_marketing"),before="_resume_guard")
        | blocked.to(register.register_submitted,cond=_resuming("register_submitted"),before="_resume_guard")
        | blocked.to(verify.verify_ready,cond=_resuming("verify_ready"),before="_resume_guard")
        | blocked.to(verify.verify_fetch,cond=_resuming("verify_fetch"),before="_resume_guard")
        | blocked.to(verify.verify_codeready,cond=_resuming("verify_codeready"),before="_resume_guard")
        | blocked.to(verify.verify_focus,cond="resume_code_focus",before="_resume_guard")
        | blocked.to(verify.verify_filled,cond=_resuming("verify_filled"),before="_resume_guard")
        | blocked.to(verify.verify_submitted,cond=_resuming("verify_submitted"),before="_resume_guard")
        | blocked.to(post.post_inspect,cond=_resuming("post_inspect"),before="_resume_guard")
        | blocked.to(post.post_tracking,cond=_resuming("post_tracking"),before="_resume_guard")
        | blocked.to(post.post_cookies,cond=_resuming("post_cookies"),before="_resume_guard")
        | blocked.to(post.post_onboarding,cond=_resuming("post_onboarding"),before="_resume_guard")
        | blocked.to(post.post_home,cond=_resuming("post_home"),before="_resume_guard")
        | blocked.to(post.post_profile,cond=_resuming("post_profile"),before="_resume_guard")
        | blocked.to(backup.backup_check,cond=_resuming("backup_check"),before="_resume_guard")
        | blocked.to(backup.backup_wait,cond="resume_backup",before="_resume_guard")
        | blocked.to(None,on="_cannot_resume")
    )

    def __init__(self,device,inputs,checkpoint,*,on_progress=None,ui=None,saved=None,poll_interval=.5,auto_resume=False,history=None,stop_event=None,after_discard=None,start_at=None,page_handlers=None):
        if start_at not in (None,"prepare_ipbaseline") or (saved and start_at is not None):
            raise ValueError("Unsupported manual start node")
        if start_at and inputs.skip_ip_rotation:
            raise ValueError("Manual IP start requires rotation")
        self.device,self.inputs,self.checkpoint=device,inputs,checkpoint
        self._backup_deadline=None
        self.on_progress=on_progress
        self.page_handlers=dict(page_handlers or {})
        if any(not isinstance(kind,str) or not callable(callback) for kind,callback in self.page_handlers.items()):
            raise TypeError("Page handlers must map page kinds to callables")
        self.ui=ui if ui is not None else Interaction(device,BUNDLE_ID)
        self.page=None
        self.poll_interval=poll_interval
        self.auto_resume=auto_resume
        self.stop_event=stop_event
        self.history=history if history is not None else IPHistory()
        self._terminal=ThreadEvent()
        self._fatal=None
        self._restoring=False
        self._ui_revision=0
        self.data=saved["data"] if saved else {"intents":{},"ack":{},"deadline":0}
        if start_at is not None:self.data["start_at"]=start_at
        if after_discard is not None:
            if saved or not isinstance(after_discard,dict) or after_discard.get("verified") is not True or after_discard.get("backup_created") is not False or not isinstance(after_discard.get("current_idfv"),str) or not after_discard["current_idfv"]:
                raise CheckpointError("Invalid prior discard receipt")
            self.data["clean_environment_idfv"]=after_discard["current_idfv"]
        initial=saved["state"] if saved else "new"
        if not isinstance(self.data,dict) or not isinstance(self.data.get("intents"),dict) or not isinstance(self.data.get("ack"),dict):
            raise CheckpointError("Invalid registration action history")
        valid={state.value for state in type(self).states_map.values()}
        if initial not in valid: raise CheckpointError("Invalid registration state")
        configuration=saved.get("configuration") if saved else None
        if saved:
            if not configuration:
                parent=initial.split("_",1)[0]
                if parent=="prepare": parent="preparation"
                configuration=([parent,initial] if parent in ("preparation","register","verify","post","backup","discard") else [initial])
            if not isinstance(configuration,list) or any(value not in valid for value in configuration) or configuration[-1]!=initial:
                raise CheckpointError("Invalid saved state configuration")
            if initial=="done" and (self.data.get("completed") is not True or (self.data.get("backup",{}).get("operation_completed") is not True or self.data.get("backup",{}).get("readback_verified") is not True)):
                raise CheckpointError("Completed checkpoint lacks verified backup")
        model=SimpleNamespace(state=OrderedSet(configuration)) if saved else None
        super().__init__(model=model)

    @property
    def state(self):
        values=list(self.configuration_values)
        return values[-1] if values else "new"

    @property
    def machine(self): return self

    def on_invoke_register(self,ctx): return OCRWatch().run(ctx)
    def on_invoke_verify(self,ctx): return OCRWatch().run(ctx)
    def on_invoke_post(self,ctx): return OCRWatch().run(ctx)
    def on_invoke_blocked(self,ctx):
        if self._can_auto_resume(): return timeout(RECOVERY_WAIT,on="resume").run(ctx)
        # The backup deadline can expire while the blocked checkpoint is saved.
        self._terminal.set()

    def _uses_retry_budget(self,code,phase,retryable_read=False):
        if retryable_read:return True
        if phase in READ_ONLY_QUERY_PHASES and code in READ_ONLY_QUERY_ERRORS:return True
        return (code in {"stage_timeout","timeout","OperationTimeout","AppStateTimeout"} and
                ((phase.startswith(("register_","post_")) and phase!="register_launch") or
                 phase in {"verify_ready","verify_codeready","verify_focus","verify_filled","verify_submitted"}))

    def _recoverable_timeout(self,code,phase,retryable_read=False):
        if not self.auto_resume or self._fatal: return False
        if phase=="backup_wait" and self._backup_deadline is not None:
            if time.time()+RECOVERY_WAIT >= self._backup_deadline:return False
            failure=self.data.get("failure") or {}
            if failure.get("phase")=="backup_readback" and failure.get("details",{}).get("attempts",0)>=3:
                return False
        if self._uses_retry_budget(code,phase,retryable_read):
            if phase=="prepare_ipwait" and not self.data["intents"].get("ip_change"):return False
            return self.data.get("query_retries",{}).get(phase,0)<3
        if code=="operation_failed" and phase=="prepare_resetwait":
            return self.resume_failed_reset()
        if code in TRANSIENT_OCR_ERRORS:
            return (phase.startswith(("register_","verify_","post_"))
                    and self.data.get("ocr_recoveries",{}).get(phase,0)<3)
        if code not in ("stage_timeout","timeout","OperationTimeout","AppStateTimeout"):
            return False
        if phase=="register_launch":return False
        if phase.startswith(("register_","post_")) or phase in ("verify_ready","verify_codeready","verify_focus","verify_filled","verify_submitted"):
            return True
        if phase=="prepare_ipwait": return bool(self.data["intents"].get("ip_change"))
        if phase in ("prepare_resetwait","prepare_resetsettle"): return bool(self.data.get("reset_operation_id"))
        if phase=="backup_wait": return bool(self.data.get("backup_operation_id"))
        if phase=="discard_wait": return bool(self.data.get("discard_operation_id"))
        return False

    def _can_auto_resume(self):
        failure=self.data.get("failure") or {}
        return self._recoverable_timeout(failure.get("code"),self.data.get("resume_state",""),failure.get("retryable_read",False))

    def _retry_blocked_error(self,error):
        return self._recoverable_timeout(getattr(error,"error_code",None) or type(error).__name__,self.data.get("resume_state",""),getattr(error,"retryable_read",False))

    def _entered(self,state,event=None):
        self._ui_revision+=1
        if state.value in ("preparation","register","verify","post","backup","discard"): return
        self._restoring = str(event) == "resume"
        if state.value.startswith(("register_","verify_","post_")) and state.value!="register_launch":
            self.data.pop("ip_recovery",None)
        self.data["ocr_observations"]=0
        self.data["empty_field_reads"]={}
        budget=BUDGETS.get(state.value,90 if state.value.startswith("post_") else 60)
        self.data["deadline"]=time.time()+budget
        if state.value=="backup_wait":
            if self._backup_deadline is None:self._backup_deadline=self.data["deadline"]
            self.data["deadline"]=self._backup_deadline
        if state.value=="verify_ready":
            self.data.setdefault("code_not_before",time.time()+CODE_INITIAL_WAIT)
        if state.value in ("verify_ready","verify_fetch"):
            self.data["deadline"]=self.data.setdefault("verification_deadline",time.time()+CODE_WAIT_SECONDS)
        if not self._fatal: self._save()
        if self.on_progress and not self._fatal:
            self.on_progress({"status":"blocked" if state.value=="blocked" else "completed" if state.value=="done" else "running",
                "timestamp":time.time(),"phase":state.value,"username":self.inputs.username,
                "submit_retries":self.data.get("submit_retries",0),
                "automatic_recoveries":self.data.get("automatic_recoveries",0),
                "query_retries":dict(self.data.get("query_retries",{})),
                "error":self.data.get("failure"),
                "operation_id":self._operation_id(),"checkpoint_path":str(self.checkpoint.path)})

    def _capture_page(self,page):
        self.page=page
        for kind,receipt in list(self.data.get("page_actions",{}).items()):
            if receipt.get("status")=="confirmed" and page.kind!=kind:
                self.data["page_actions"].pop(kind)
                self.data["intents"].pop("page_action_"+kind,None)
        self.data["ocr_observations"]=self.data.get("ocr_observations",0)+1
        streaks=self.data.setdefault("empty_field_reads",{})
        for name,label in (("username","Nom d'utilisateur"),("email","Adresse email"),("code","Saisis le code de vérification ici")):
            kinds=("verification","verification_uncertain") if name=="code" else ("form",)
            empty=(page.kind in kinds and not self.edit_menu_visible(page) and page.has(label))
            streaks[name]=streaks.get(name,0)+1 if empty else 0
        if page.kind!="save_password": self.data.pop("save_popup_pending",None)

    def _keep_preflight(self,data):
        self.history.claim(data["initial_ip"])
        if self.inputs.previous_ip is not None:self.history.claim(self.inputs.previous_ip)
        self.data.update(data);self._save()
    def manual_ip_start(self):return self.data.get("start_at")=="prepare_ipbaseline"
    def rotation_disabled(self):return self.inputs.skip_ip_rotation is True
    def environment_prepared(self):return self.inputs.prepared_environment is True
    def environment_after_discard(self):return not self.environment_prepared() and bool(self.data.get("clean_environment_idfv"))
    def environment_needs_reset(self):return not self.environment_prepared() and not self.environment_after_discard()
    def _keep_prepared(self,data):
        self._keep_preflight(data)
        self.data["registration_idfv"]=data["expected_idfv"]
        self._save()
    def _keep_reset(self,data):
        self.data["reset"]=data
        self.data["registration_idfv"]=data["current_idfv"]
        self.data["reset_not_before"]=time.time()+RESET_SETTLE_WAIT
        self.data.pop("before",None)
        self._save()
    def reset_settled(self,data):return data is not None and data==self.data.get("reset_operation_id")
    def _keep_baseline(self,data):
        self.history.claim(data)
        self.data["ip_baseline"]=data;self._save()
    def _keep_ip(self,data):
        self.data["ip_candidate"]=data
        self.data["ip_is_new"]=self.history.claim(data)
        if self.data["ip_is_new"]:
            self.data["ip_result"]={"previous_ip":self.data["ip_baseline"],"current_ip":data,"changed":True}
        self._save()
    def ip_is_new(self):return self.data.get("ip_is_new") is True
    def ip_is_repeated(self):return self.data.get("ip_is_new") is False
    def _renew_ip_request(self):
        # A confirmed used address starts a new rotation, not a replay of an unknown request.
        self.data["ip_baseline"]=self.data["ip_candidate"]
        self.data["intents"].pop("ip_change",None)
        self.data.pop("ip_request_ack",None);self.data.pop("ip_result",None)
        self._save()
    def _keep_code(self,data): self.data["code"]=data; self._save()
    def _keep_backup(self,data):
        if (not isinstance(data,dict) or data.get("operation_completed") is not True
                or data.get("readback_verified") is not True):
            raise RegistrationActionError("backup_not_verified")
        self.data["backup"]=data
        self._save()

    def page_welcome(self,page): return page.kind=="welcome"
    def failed_round_welcome(self,page):
        return (page.kind=="welcome" and self.data.get("ip_recoveries",0)>0
                and bool(self.data.get("registration_submit_ack")))
    def page_requires_discard(self,page): return page.kind in ("ip_blocked","account_blocked","phone_required")
    def phone_required_error(self,error):
        return (isinstance(error,(RegistrationActionError,PageError))
                and self._fatal is None and not (self.stop_event is not None and self.stop_event.is_set())
                and self.page is not None and self.page.kind=="phone_required")
    def can_retry_username(self,page):
        return page.username_taken and not self.data["intents"].get("submit_registration")
    def resume_username_retry(self):
        return (self.data.get("resume_state")=="register_username_back" or
                (self.data.get("resume_state")=="register_username" and
                 self.data.get("failure",{}).get("code")=="validation_error" and
                 self.data.get("failure",{}).get("rejected_field")=="username"))
    def _prepare_username_retry(self):
        if self.data.get("username_retry_pending"):return
        if self.data["intents"].get("submit_registration"):
            raise RegistrationActionError("registration_already_submitted",outcome_unknown=True)
        retries=self.data.get("username_retries",0)
        if retries>=10:raise RegistrationActionError("username_retry_exhausted")
        original=self.inputs.username
        match=re.fullmatch(r"(.*?)([0-9]+)$",original)
        prefix,suffix=match.groups() if match else (original,"")
        tried=self.data.setdefault("username_retry_history",[])
        if original not in tried:tried.append(original)
        if len(suffix)<4:
            username=prepare_username(original+secrets.choice(string.digits))
        else:
            while True:
                username=prepare_username(prefix+f"{secrets.randbelow(10000):04d}")
                if username not in tried:break
        self.inputs=replace(self.inputs,username=username)
        self.data.update(username_retries=retries+1,username_retry_pending=True)
        for key in list(self.data["intents"]):
            if key.startswith("fill_"):self.data["intents"].pop(key)
        for key in ("ack","blurred","blur_attempts","empty_field_reads","input_retries"):
            self.data[key]={}
        for key in ("focused_field","terms_checked","marketing_disabled"):
            self.data.pop(key,None)
        self._save()
    def _finish_username_retry(self):
        self.data.pop("username_retry_pending",None)
        self.data["intents"].pop("username_back",None)
        self.data.pop("username_back_ack",None)
        self._save()
    def recovered_verification(self,page): return bool(self.data.get("ip_recovery")) and self.page_verification(page)
    def recovered_code_submitted(self,page): return self.recovered_verification(page) and bool(self.data["intents"].get("submit_code"))
    def recovered_code_filled(self,page): return self.recovered_verification(page) and bool(self.data["intents"].get("fill_code"))
    def recovered_post(self,page): return bool(self.data.get("ip_recovery")) and self.page_post(page)
    def recovered_form(self,page): return bool(self.data.get("ip_recovery")) and self.page_form(page)
    def recovered_empty_form(self,page): return self.recovered_form(page) and page.has("Nom d'utilisateur")
    def page_email_choice(self,page): return page.kind=="email_choice"
    def page_email_taken(self,page): return page.kind=="email_taken" and self.state!="register_email_back"
    def registration_entry_visible(self,page): return page.kind in ("welcome","email_choice")
    def resume_email_back(self):
        return (self.data.get("resume_state")=="register_email_back"
                and self.data.get("failure",{}).get("code")!="email_taken")
    def page_form(self,page): return page.kind=="form"
    def page_verification(self,page):
        return page.kind=="verification"
    def late_form_verification(self,page):
        return (self.state in ("register_terms","register_marketing")
                and self.page_verification(page)
                and all(self.data["ack"].get(name) for name in ("username","email","password"))
                and self.data.get("blurred",{}).get("email")
                and self.data.get("terms_checked") and self.data.get("marketing_disabled"))
    def page_post(self,page): return page.kind in ("cookies","tracking_prompt","onboarding","home","profile")
    def page_action_confirmed(self,page):
        receipt=self.data.get("page_actions",{}).get(page.kind,{})
        return receipt.get("status")=="confirmed"
    def page_action_ready(self,page):
        return page.kind in self.page_handlers and not self.page_action_confirmed(page)
    def page_human_verification(self,page): return page.kind=="human_verification"
    def page_rejected(self,page):
        if self.state=="register_email_back" and page.kind=="email_taken":return False
        return page.kind in ("human_verification","foreign_profile","phone_required","validation_error","email_taken")
    def _field_still_empty(self,page,name,label):
        return (page.kind in (("verification","verification_uncertain") if name=="code" else ("form",)) and not self.edit_menu_visible(page)
                and bool(self.data["ack"].get(name)) and page.has(label)
                and page.target_ready(label) and self.data.get("empty_field_reads",{}).get(name,0)>=1)
    def username_still_empty(self,page):return self._field_still_empty(page,"username","Nom d'utilisateur")
    def email_still_empty(self,page):return self._field_still_empty(page,"email","Adresse email")
    def code_still_empty(self,page):return self._field_still_empty(page,"code","Saisis le code de vérification ici")
    def _fresh_screen(self,page):return page.revision==self._ui_revision
    def _focus_timer_ready(self,data):
        return (data is not None and data==self._ui_revision==self.data.get("focus_revision")
                and time.monotonic()>=self.data.get("focus_click_monotonic",float("inf"))+INPUT_FOCUS_WAIT)

    def username_visible(self,page): return (not self.page_rejected(page) and self.submission_username_confirmed(page) and not self.edit_menu_visible(page)
            )
    def email_visible(self,page): return (not self.page_rejected(page) and self.submission_email_confirmed(page) and not self.edit_menu_visible(page)
            )
    def password_confirmed(self,page): return page.kind=="form" and bool(self.data["ack"].get("password")) and not self.edit_menu_visible(page)
    def terms_confirmed(self,page): return page.kind=="form" and bool(self.data.get("terms_checked"))
    def form_confirmed(self,page): return (page.kind=="form" and bool(self.data.get("marketing_disabled"))
            and self.submission_username_confirmed(page) and self.submission_email_confirmed(page)
            and page.target_ready("Continuer",lower_half=True))
    def need_terms(self,page): return page.kind=="form" and not self.data.get("terms_checked")
    def need_marketing(self,page): return page.kind=="form" and not self.data.get("marketing_disabled")
    def code_ready(self,page): return not self.page_rejected(page) and bool(self.data.get("code")) and page.target_ready("Saisis le code de vérification ici")
    def code_visible(self,page): return (not self.page_rejected(page) and bool(self.data["ack"].get("code")) and bool(self.data.get("blurred",{}).get("code"))
            and not page.has("Saisis le code de vérification ici") and page.target_ready("Vérifier")
            and not self.code_menu_visible(page))
    def edit_menu_visible(self,page): return page.has("Coller") or page.has("Copier") or page.has("Sélectionner")
    def field_menu_visible(self,page):
        field=self.state.removeprefix("register_")
        return field in ("username","email","password") and bool(self.data["ack"].get(field)) and self.edit_menu_visible(page) and not self.page_rejected(page)

    def code_menu_visible(self,page): return not self.page_rejected(page) and bool(self.data["ack"].get("code")) and self.edit_menu_visible(page)
    def save_popup_ready(self,page): return page.kind=="save_password" and not self.data.get("save_popup_pending")
    def current_tracking(self): return self.page is not None and self.page.kind=="tracking_prompt"
    def left_tracking(self,page): return page.kind not in ("tracking_prompt","save_password")
    def left_cookies(self,page): return page.kind not in ("cookies","save_password")
    def left_onboarding(self,page): return page.kind not in ("onboarding","save_password")
    def left_home(self,page): return page.kind not in ("home","save_password")
    def retry_onboarding(self,page): return page.kind=="onboarding" and time.time()>=self.data.get("welcome_next_attempt",0)
    def current_cookies(self): return self.page is not None and self.page.kind=="cookies"
    def current_onboarding(self): return self.page is not None and self.page.kind=="onboarding"
    def current_home(self): return self.page is not None and self.page.kind=="home"
    def current_profile(self): return self.page is not None and self.page.kind=="profile"

    def _record_error(self,error):
        if isinstance(error,CheckpointError): self._fatal=error
        phase=self.data.get("resume_state",self.state) if self.state=="blocked" else self.state
        operation_id=getattr(error,"operation_id",None)
        if isinstance(operation_id,str) and operation_id:
            if phase in ("prepare_resetsubmit","prepare_resetwait") and not self.data.get("reset_operation_id"):
                self.data["reset_operation_id"]=operation_id
            elif phase in ("backup_submit","backup_wait") and not self.data.get("backup_operation_id"):
                self.data["backup_operation_id"]=operation_id
            elif phase in ("discard_submit","discard_wait") and not self.data.get("discard_operation_id"):
                self.data["discard_operation_id"]=operation_id
        self.data["resume_state"]=phase
        failure={"code":getattr(error,"error_code",None) or type(error).__name__,
                 "phase":getattr(error,"phase",None) or phase,"exception_type":type(error).__name__,
                 "outcome_unknown":getattr(error,"outcome_unknown",False)}
        if getattr(error,"retryable_read",False):
            failure.update(retryable_read=True,read_kind=getattr(error,"read_kind",None))
        if getattr(error,"http_status",None) is not None:
            failure["http_status"]=error.http_status
        if phase.startswith(("register_","verify_","post_")):
            failure.update(observed_page=self.page.kind if self.page else None,
                           ocr_observations=self.data.get("ocr_observations",0))
        if isinstance(error,AppStateCheckError):
            failure.update(failed_checks=error.failed_checks,details=error.details,operation_completed=error.operation_completed)
        if self.page is not None and self.page.username_taken:
            failure["rejected_field"]="username"
        elif self.page is not None and self.page.kind=="email_taken":
            failure["rejected_field"]="email"
        self.data["failure"]=failure
        if failure["code"] in TRANSIENT_OCR_ERRORS:
            counts=self.data.setdefault("ocr_recoveries",{})
            counts[phase]=counts.get(phase,0)+1
            failure["ocr_recoveries"]=counts[phase]

    def _record_blocked_error(self,error): self._record_error(error); self._stopped()
    def _page_failure(self,page):
        self._record_error(RegistrationActionError(page.kind))
    def _email_taken_after_back(self,page):
        self._capture_page(page)
        self._record_error(RegistrationActionError("email_taken"))
    def _code_delay_elapsed(self): return time.time()>=self.data["code_not_before"]
    def _expired(self): return time.time()>=self.data["deadline"]
    def launch_restart_due(self):return self._expired() and self.data.get("launch_restarts",0)<3
    def resume_launch(self):
        return (self.data.get("resume_state")=="register_launch" and
                self.data.get("failure",{}).get("code")!="launch_restart_exhausted")
    def _timeout_failure(self):
        unknown=self.state in ("register_submitted","verify_submitted")
        code="registration_submit_retry_exhausted" if self.state=="register_submitted" and self.data.get("submit_retries",0)>=2 else "stage_timeout"
        if self.state=="register_launch" and self.data.get("launch_restarts",0)>=3:code="launch_restart_exhausted"
        self._record_error(RegistrationActionError(code,outcome_unknown=unknown))
    def _interrupted(self):
        self._record_error(RegistrationActionError("execution_interrupted",outcome_unknown=True))

    def _operation_id(self):
        phase=self.data.get("resume_state",self.state) if self.state=="blocked" else self.state
        if phase.startswith("discard_"): return self.data.get("discard_operation_id")
        if phase.startswith("backup_"): return self.data.get("backup_operation_id")
        if phase.startswith("prepare_reset"): return self.data.get("reset_operation_id")
        return None

    def _resume_guard(self):
        self._restoring=True
        self.inputs.validate()
        phase=self.data.get("resume_state","")
        failure=self.data.get("failure") or {}
        if self.data.get("query_retries",{}).get(phase,0)>=3:
            raise RegistrationActionError("read_only_retry_exhausted")
        if self._uses_retry_budget(failure.get("code"),phase,failure.get("retryable_read",False)):
            retries=self.data.setdefault("query_retries",{})
            retries[phase]=retries.get(phase,0)+1
            self._save()
        current=self.data.get("registration_idfv")
        if phase=="discard_route":current=self.data.get("discard_result",{}).get("current_idfv")
        if phase=="prepare_resetsubmit" and self.data.get("recovery_restore_completed"):
            self._read("identity",self.device.app_state.check_current_state,BUNDLE_ID,expected_idfv=self.data["expected_idfv"],timeout=30)
        if current and not (phase in ("discard_submit","discard_wait") and self.data.get("discard_operation_id")):
            self._read("identity",self.device.app_state.check_current_state,BUNDLE_ID,expected_idfv=current,timeout=30)
        elif phase.startswith(("register_","verify_","post_","backup_")):
            raise RegistrationActionError("registration_identity_missing")
        if phase in ("prepare_ipsubmit","prepare_ipwait"):
            self.data["ip_deadline"]=max(self.data.get("ip_deadline",0),time.time()+180)
        self.data.pop("failure",None)
        if phase.startswith(("register_","verify_","post_")) and phase not in ("register_launch","register_restart"):self._observe()

    def _resume_focus(self,name,paste_state,focus_state):
        phase=self.data.get("resume_state")
        return phase==focus_state or (phase==paste_state and not self.data["intents"].get("fill_"+name))
    def resume_username_focus(self):return self._resume_focus("username","register_username","register_username_focus")
    def resume_email_focus(self):return self._resume_focus("email","register_email","register_email_focus")
    def resume_password_focus(self):return self._resume_focus("password","register_password","register_password_focus")
    def resume_code_focus(self):return self._resume_focus("code","verify_filled","verify_focus")

    def resume_recovered_reset(self):
        return (self.data.get("resume_state")=="prepare_resetsubmit"
                and self.data.get("recovery_restore_completed") is True
                and bool(self.data.get("recovery_restore_operation_id"))
                and not self.data.get("reset_operation_id") and not self.data["intents"].get("reset"))

    def resume_reset(self):
        return self.data.get("resume_state") in ("prepare_resetsubmit","prepare_resetwait") and bool(self.data.get("reset_operation_id"))
    def resume_ip(self):
        return self.data.get("resume_state") in ("prepare_ipsubmit","prepare_ipwait") and bool(self.data["intents"].get("ip_change"))
    def resume_backup(self):
        return self.data.get("resume_state") in ("backup_submit","backup_wait") and bool(self.data.get("backup_operation_id"))
    def resume_discard(self):
        return self.data.get("resume_state") in ("discard_submit","discard_wait") and bool(self.data.get("discard_operation_id"))

    def resume_failed_reset(self):
        failure=self.data.get("failure") or {}
        return (self.data.get("resume_state")=="prepare_resetwait" and
                failure.get("code")=="operation_failed" and not failure.get("outcome_unknown") and
                self.data.get("reset_retries",0)<3)

    def _prepare_reset_retry(self,data):
        if self.data.get("reset_retry_ready"):return
        self.data.setdefault("failed_reset_operations",[]).append(self.data["reset_operation_id"])
        self.data["reset_retries"]=self.data.get("reset_retries",0)+1
        self.data["intents"].pop("reset",None)
        for key in ("reset_operation_id","reset_completed_operation"):
            self.data.pop(key,None)
        self.data["reset_retry_ready"]=True
        self._save()

    def _keep_discard(self,data):
        if not isinstance(data,dict) or data.get("verified") is not True or data.get("backup_created") is not False:
            raise RegistrationActionError("discard_reset_not_verified")
        self.data["discard_result"]=data;self._save()
    def _discard_finished(self):
        self.data["discard_email"]=True
        code="phone_required" if self.data.get("discard_reason")=="phone_required" else "failed_registration_discarded"
        self.data["failure"]={"code":code,"phase":"discarded"}
        self._save();self._terminal.set()

    def code_wait_expired(self):
        return (self.state in ("verify_ready","verify_fetch") and not self.data.get("code")
                and time.time() >= self.data["verification_deadline"])

    def _discard_missing_code(self):
        self.data.update(discard_reason="verification_code_timeout",discard_email=True,
                         discard_policy="discard_email")
        self._save()

    def _begin_discard_policy(self):
        if self.page is not None:self.data["discard_reason"]=self.page.kind
        self.data["discard_email"]=bool((self.page is not None and self.page.kind in ("account_blocked","phone_required")) or self.data["intents"].get("fill_code") or
            self.data.get("ack",{}).get("code") or self.data.get("code_submit_ack"))
        self.data["discard_policy"]="discard_email" if self.data["discard_email"] else "reuse_email"
        self._save()

    def reuse_discarded_email(self):return self.data.get("discard_email") is False

    def _prepare_email_retry(self):
        cleaned=self.data["discard_result"]
        self.data.setdefault("discard_history",[]).append(dict(cleaned,policy="reuse_email"))
        self.data["registration_idfv"]=cleaned["current_idfv"]
        self.data["email_retries"]=self.data.get("email_retries",0)+1
        if self.data["email_retries"]>3:raise RegistrationActionError("email_ip_retry_exhausted")
        # A verified full reset permits fresh input intents with the SAME inputs/password.
        self.data["intents"]={}
        for key in ("ack","blurred","blur_attempts","input_retries","empty_field_reads"):
            self.data[key]={}
        for key in ("code","code_not_before","verification_deadline","registration_submit_ack",
                    "code_submit_ack","code_submit_not_before","code_submit_observations","code_submit_retries","terms_checked","marketing_disabled","focused_field",
                    "submit_retries","submit_not_before","submit_form_observations",
                    "ip_request_ack","ip_result","ip_candidate","ip_is_new","ip_recovery",
                    "welcome_attempts","welcome_next_attempt","save_popup_pending","save_popup_attempts",
                    "discard_operation_id","discard_result","failure","resume_state"):
            self.data.pop(key,None)
        self._save()
    def _cannot_resume(self):
        phase=self.data.get("resume_state","")
        code="discard_operation_id_unknown" if phase.startswith("discard_") else "reset_operation_id_unknown" if phase.startswith("prepare_reset") else "backup_operation_id_unknown" if phase.startswith("backup_") else "ip_request_outcome_unknown"
        self._record_error(RegistrationActionError(code,outcome_unknown=True))
        self._stopped()

    def _save(self):
        self.checkpoint.save({"version":1,"engine":"python-statemachine","state":self.state,
            "configuration":list(self.configuration_values),"inputs":asdict(self.inputs),"data":self.data})
    def _stopped(self):
        recover=self._can_auto_resume()
        if recover: self.data["automatic_recoveries"]=self.data.get("automatic_recoveries",0)+1
        if not self._fatal: self._save()
        if not recover: self._terminal.set()
    def _finished(self):
        self.data.pop("resume_state",None)
        self.data.pop("failure",None)
        self.data["completed"]=True
        try:
            self._save()
        except CheckpointError as error:
            self._fatal=error
        finally:
            self._terminal.set()

    def result(self):
        return {"status":"completed" if self.state=="done" else "discarded" if self.state=="discarded" else "blocked","phase":self.state,
                "resume_state":self.data.get("resume_state"),"error":self.data.get("failure"),
                "operation_id":self._operation_id(),"checkpoint_path":None if self.state=="done" else str(self.checkpoint.path),
                "username":self.inputs.username,"backup_id":self.data.get("backup",{}).get("backup_id"),"may_repeat_mutation":False,
                "next_start":"change_ip" if self.state=="discarded" else None,
                "discard_receipt":({key:self.data.get("discard_result",{}).get(key) for key in ("verified","backup_created","current_idfv")} if self.state=="discarded" else None)}

    def run(self):
        self._terminal.clear()
        try:
            if self.state=="new": self.send("begin")
            elif self.state not in ("done","discarded"):
                if self.state!="blocked": self.send("suspend")
                self._terminal.clear()
                self.send("resume")
            if self.stop_event is None:
                if self.state not in ("done","discarded"): self._terminal.wait()
            else:
                while self.state not in ("done","discarded") and not self._terminal.wait(.1):
                    if self.stop_event.is_set():
                        self.auto_resume=False
                        if self.state=="blocked": self._terminal.set()
                        else: self.send("suspend")
        except BaseException:
            if self.state not in ("blocked","done","discarded"):self.send("suspend")
            raise
        if self._fatal: raise self._fatal
        result=self.result()
        if self.state in ("done","discarded"): self.checkpoint.finish()
        return result


def run_registration(device,inputs,*,checkpoint_path=None,on_progress=None,checkpoint_store=None,history=None,stop_event=None,after_discard=None,start_at=None,page_handlers=None):
    if start_at not in (None,"prepare_ipbaseline"):raise ValueError("Unsupported manual start node")
    if start_at and inputs.skip_ip_rotation:raise ValueError("Manual IP start requires rotation")
    if not isinstance(inputs,RegistrationInputs): raise TypeError("Expected RegistrationInputs")
    inputs.validate()
    checkpoint=checkpoint_store if checkpoint_store is not None else Checkpoint.create(checkpoint_path)
    with checkpoint.locked():
        return RegistrationFlow(device,inputs,checkpoint,on_progress=on_progress,auto_resume=True,history=history,stop_event=stop_event,after_discard=after_discard,start_at=start_at,page_handlers=page_handlers).run()


def resume_registration(device,checkpoint_path,*,on_progress=None,checkpoint_store=None,history=None,stop_event=None,page_handlers=None):
    checkpoint=checkpoint_store if checkpoint_store is not None else Checkpoint(checkpoint_path)
    with checkpoint.locked():
        saved=checkpoint.load()
        try:
            values=saved["inputs"]
            if not isinstance(values,dict) or not isinstance(values.get("password"),str):
                raise ValueError
            inputs=RegistrationInputs(**values)
            if inputs.username!=values.get("username"): raise ValueError
        except (KeyError,TypeError,ValueError): raise CheckpointError("Invalid saved registration inputs") from None
        return RegistrationFlow(device,inputs,checkpoint,on_progress=on_progress,saved=saved,auto_resume=True,history=history,stop_event=stop_event,page_handlers=page_handlers).run()
