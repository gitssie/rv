"""Business callbacks for the StateChart model; no state routing here."""
import time
from functools import wraps
from zxtouch.interaction import Interaction
from . import BUNDLE_ID
from .pages import Page, PageError
from .network import (validate_change_url, wait_for_phone_ip, request_ip_change, wait_for_ip_candidate)
from .verification import validate_code_url, wait_for_code
from .retry import read_call, read_operation

CODE_SUBMIT_RETRY_WAIT = 15.
CODE_WAIT_SECONDS = 180.

def ui_action(callback):
    @wraps(callback)
    def ordered(self,*args,**kwargs):
        self._ui_revision+=1
        try:return callback(self,*args,**kwargs)
        finally:self._ui_revision+=1
    return ordered


class RegistrationActionError(RuntimeError):
    def __init__(self, code, *, outcome_unknown=False):
        super().__init__(code)
        self.error_code = code
        self.outcome_unknown = outcome_unknown


class RegistrationActions:
    @ui_action
    def _handle_page_action(self,page):
        """Run an injected UI adapter; routing and registration stay in this engine."""
        records=self.data.setdefault('page_actions',{})
        if page.kind in records:
            raise RegistrationActionError('page_action_replay_blocked',outcome_unknown=True)
        # A pending record survives recovery even when ordinary form intents reset.
        records[page.kind]={'status':'pending'}
        self._intent('page_action_'+page.kind)
        try:
            receipt=self.page_handlers[page.kind](page,self.ui)
        except Exception as error:
            raise RegistrationActionError('page_action_outcome_unknown',outcome_unknown=True) from error
        if not isinstance(receipt,dict) or receipt.get('verified') is not True:
            raise RegistrationActionError('page_action_not_confirmed',outcome_unknown=True)
        observed=self._observe()
        records[page.kind]={'status':'confirmed','observed_page':observed.kind}
        self._save()

    def _pause_for_human_verification(self):
        # Read-only handoff. No UI mutation or intent is dispatched; the blocked
        # state's existing entry callbacks persist the resumable checkpoint.
        self._record_error(RegistrationActionError("human_verification_required"))

    def _read(self,kind,callback,*args,**kwargs):
        return read_call(kind,callback,*args,**kwargs)

    def _observe(self):
        frame, elements = self._ocr_snapshot()
        self.page = Page(frame, tuple(elements), self.inputs.email, self.inputs.username)
        return self.page

    def _ocr_snapshot(self):
        def read():
            frame,elements=self.ui.observe()
            if not isinstance(frame,dict) or any(
                    not isinstance(frame.get(key),(int,float)) or frame[key]<=0 for key in ("width","height")):
                raise ValueError("Invalid OCR frame")
            elements=tuple(elements)
            if any(not isinstance(e.text,str) or
                   any(not isinstance(getattr(e,key),(int,float)) for key in ("x","y","width","height"))
                   for e in elements):raise ValueError("Invalid OCR elements")
            return frame,elements
        return self._read("ocr",read)

    def _intent(self, action):
        if self.data["intents"].get(action):
            raise RegistrationActionError("mutation_replay_blocked", outcome_unknown=True)
        self.data["intents"][action] = True
        self._save()  # Dispatch is allowed only after intent is durable.

    def _remaining(self):
        value = self.data["deadline"] - time.time()
        if value <= 0: raise RegistrationActionError("stage_timeout")
        return value

    @read_operation("preflight")
    def _preflight(self, event=None):
        self.inputs.validate()
        if not self.rotation_disabled():validate_change_url(self.inputs.change_url)
        validate_code_url(self.inputs.code_url)
        caps = self.device.control.authorize()
        if caps.get("device_tap_hold") != 1: raise RegistrationActionError("device_tap_hold_missing")
        options={"timeout":self._remaining()}
        if self.data.get("clean_environment_idfv"):options["expected_idfv"]=self.data["clean_environment_idfv"]
        before = self.device.app_state.check_current_state(BUNDLE_ID, **options)
        if self.data.get("clean_environment_idfv") and before.get("current_idfv")!=self.data["clean_environment_idfv"]:
            raise RegistrationActionError("clean_environment_identity_changed")
        current = before["current_idfv"]
        # Keep only the required old note baseline, not all historical account notes.
        return {"before": {"bundle_id": BUNDLE_ID, "current_idfv": current,
                            "backups": [b for b in before["backups"] if b.get("idfv") == current]},
                "expected_idfv": current,
                "initial_ip": wait_for_phone_ip(self.device, timeout=min(30,self._remaining()))}

    def _submit_reset(self, event=None):
        self.data.pop("reset_retry_ready",None)
        self.data.pop("reset_completed_operation",None)
        self._intent("reset")
        operation = self.device.app_state.backup_and_reset(BUNDLE_ID,self.data["expected_idfv"])
        self.data["reset_operation_id"] = operation["operation_id"]
        self._save()
        self.send("reset_dispatched")

    def _operation_for_wait(self,kind):
        operation_id=self.data.get(kind+"_operation_id")
        if not operation_id:raise RegistrationActionError(kind+"_operation_id_unknown",outcome_unknown=True)
        saved=self.data.get(kind+"_completed_operation")
        if saved is not None and saved.get("operation_id")!=operation_id:
            raise RegistrationActionError("completed_operation_id_mismatch",outcome_unknown=True)
        return saved if saved is not None else operation_id

    def _remember_completed_operation(self,kind,record):
        if record.get("operation_id")!=self.data.get(kind+"_operation_id"):
            raise RegistrationActionError("completed_operation_id_mismatch",outcome_unknown=True)
        # Store only the server success fields needed by the existing SDK checks;
        # account notes, archive paths and unrelated metadata stay out of this receipt.
        fields=("bundle_id","backup_id","idfv","previous_idfv","current_idfv",
                "reset","verified","backup_created")
        result=record["result"]
        self.data[kind+"_completed_operation"]={
            "operation_id":record["operation_id"],"method":record["method"],"status":record["status"],
            "result":{key:result[key] for key in fields if key in result}}
        self._save()

    @read_operation("operation_wait")
    def _wait_reset(self, event=None):
        operation_id = self.data.get("reset_operation_id")
        if not operation_id: raise RegistrationActionError("reset_operation_id_unknown",outcome_unknown=True)
        return self.device.app_state.wait_backup_and_reset(self._operation_for_wait("reset"),bundle_id=BUNDLE_ID,
                        previous_catalog=self.data.get("before"),timeout=self._remaining(),
                        on_completed=lambda record:self._remember_completed_operation("reset",record))

    def _reset_retry_precheck(self,event=None):
        self.device.apps.stop(BUNDLE_ID)
        time.sleep(3)
        return self._read("identity",self.device.app_state.check_current_state,BUNDLE_ID,
            expected_idfv=self.data["expected_idfv"],timeout=self._remaining())

    @read_operation("ip")
    def _read_baseline(self, event=None):
        return wait_for_phone_ip(self.device,timeout=min(30,self._remaining()))

    def _begin_ip_recovery(self,event=None):
        self.data["ip_recovery"]=True
        self.data["ip_recoveries"]=self.data.get("ip_recoveries",0)+1
        self.data["intents"].pop("ip_change",None)
        for key in ("ip_request_ack","ip_result","ip_candidate","ip_is_new"):
            self.data.pop(key,None)
        self._save()

    @ui_action
    def _stop_for_ip_recovery(self,event=None):
        self.device.apps.stop(BUNDLE_ID)
        self.send("app_stopped")

    def _continue_after_ip(self,event=None):
        if self.page.kind=="verification":
            self.data.setdefault("verification_deadline",time.time()+CODE_WAIT_SECONDS)
        if self.page.kind=="form":
            for key in ("submit_registration","submit_code"):
                self.data["intents"].pop(key,None)
            for key in ("code","code_not_before","verification_deadline","registration_submit_ack",
                        "code_submit_ack","code_submit_not_before","code_submit_observations","code_submit_retries","terms_checked","marketing_disabled"):
                self.data.pop(key,None)
            for name,label in (("username","Nom d'utilisateur"),("email","Adresse email"),("password","Mot de passe")):
                if self.page.has(label):
                    self.data["intents"].pop("fill_"+name,None)
                    for key in ("ack","blurred","blur_attempts","input_retries"):
                        self.data.get(key,{}).pop(name,None)
        # Keep the recovery marker until the destination state is persisted.
        self._save()

    def _restart_form_after_ip(self,event=None):
        if not self.data.get("ip_recovery"):return
        # Only an observed welcome screen permits a fresh form attempt.
        for key in list(self.data["intents"]):
            if key.startswith("fill_") or key in ("submit_registration","submit_code"):
                self.data["intents"].pop(key)
        for key in ("code","code_not_before","verification_deadline","registration_submit_ack",
                    "code_submit_ack","code_submit_not_before","code_submit_observations","code_submit_retries","terms_checked","marketing_disabled","focused_field"):
            self.data.pop(key,None)
        for key in ("ack","blurred","blur_attempts","empty_field_reads","input_retries"):
            self.data[key]={}
        self._continue_after_ip()

    def _request_ip(self, event=None):
        if self.rotation_disabled():raise RegistrationActionError("ip_rotation_disabled")
        self.data["ip_not_before"] = time.time() + 125  # Retry budget plus settling if its ACK is lost.
        self.data["ip_deadline"] = time.time() + 300
        self._intent("ip_change")
        request_ip_change(self.inputs.change_url,timeout=min(10,self._remaining()))
        self.data["ip_not_before"] = time.time() + 5
        self.data["ip_request_ack"] = True
        self._save()
        self.send("ip_dispatched")

    @read_operation("ip")
    def _wait_ip(self, event=None):
        if not self.data["intents"].get("ip_change") or not self.data.get("ip_baseline"):
            raise RegistrationActionError("ip_request_context_missing",outcome_unknown=True)
        remaining = min(self._remaining(),self.data["ip_deadline"]-time.time())
        if remaining <= 0: raise RegistrationActionError("ip_wait_timeout")
        return wait_for_ip_candidate(self.device,timeout=remaining,
            settle_remaining=max(0,self.data["ip_not_before"]-time.time()))

    @ui_action
    def _launch(self, event=None):
        if self.data.pop("launch_restart_pending",False):self._save()
        if self.data.get("username_retry_pending"):self._finish_username_retry()
        self.device.apps.launch(BUNDLE_ID)

    def _restart_stalled_app(self,event=None):
        if not self.data.get("launch_restart_pending"):
            if self.data.get("launch_restarts",0)>=3:raise RegistrationActionError("launch_restart_exhausted")
            self.data["launch_restarts"]=self.data.get("launch_restarts",0)+1
            self.data["launch_restart_pending"]=True
            self._save()
        self.device.apps.stop(BUNDLE_ID)
        time.sleep(3)
        return True

    @ui_action
    def _back_for_username_retry(self,event=None):
        page=self._observe()
        if page.kind!="welcome" and not page.username_taken:
            raise RegistrationActionError("username_retry_page_changed")
        self._prepare_username_retry()
        if page.kind!="welcome":
            self._tap_registration_back(page,"username_back",target=page.taken_username_back_target)
            self.data["username_back_ack"]=True
            self._save()
        self.send("username_back_done")

    @ui_action
    def _back_for_taken_email(self,event=None):
        page=self._observe()
        if self.registration_entry_visible(page):return
        if page.kind!="email_taken":
            raise RegistrationActionError("email_back_page_changed")
        self._tap_registration_back(page,"email_back",target=page.taken_email_back_target)

    def _tap_registration_back(self,page,action,*,target=None):
        if self.data["intents"].get(action):
            raise RegistrationActionError(action+"_outcome_unknown",outcome_unknown=True)
        if target is None:target=page.back_target
        self._intent(action)
        self.ui.tap_element(target,page.frame)

    @ui_action
    def _tap(self, text, *, lower_half=False):
        if self.page is None: self._observe()
        target = self.page.target(text,lower_half=lower_half)
        if not self.page.unobscured(target): raise RegistrationActionError("target_obscured")
        self.ui.tap_element(target,self.page.frame)

    def _open_registration(self, event=None):
        if self._observe().kind == "welcome": self._tap("S'inscrire sur Vinted")

    def _open_email(self, event=None):
        if self._observe().kind == "email_choice": self._tap("Continuer avec une adresse e-mail")

    @ui_action
    def _focus_field(self,name,label):
        if name=="code" or self.page is None:self._observe()
        if self.page.target_ready(label):
            self._tap(label)
        elif (name in ("email","password") and self.page.keyboard_visible and not self.page_rejected(self.page)
              and self.data.get("focused_field")=={"email":"username","password":"email"}[name]
              and self.data["ack"].get({"email":"username","password":"email"}[name])):
            # The keyboard can cover the next field; its Next key moves focus and scrolls it into view.
            target=self.page.target("suivant",lower_half=True)
            self.ui.tap_element(target,self.page.frame)
        else:raise RegistrationActionError("input_focus_target_unavailable")
        self.data["focused_field"]=name
        self.data["focus_clicked_at"]=time.time()
        self.data["focus_click_monotonic"]=time.monotonic()
        self.data["focus_revision"]=self._ui_revision+1
        self.data.pop("focus_ready_reads",None)
        self.data["focus_wait_mode"]="click_settle"
        self._save()

    def _focus_username(self,event=None):self._focus_field("username","Nom d'utilisateur")
    def _focus_email(self,event=None):self._focus_field("email","Adresse email")
    def _focus_password(self,event=None):self._focus_field("password","Mot de passe")
    def _focus_code(self,event=None):self._focus_field("code","Saisis le code de vérification ici")

    @ui_action
    def _fill(self, name, label, value):
        if self.data["intents"].get("fill_"+name):
            if name == "password" and not self.data["ack"].get(name):
                raise RegistrationActionError("password_outcome_unknown",outcome_unknown=True)
            if self.data["ack"].get(name) and not self.data.get("blurred",{}).get(name):
                self._blur_after_input(name)
            return  # Fresh OCR checks only whether the field is empty.
        if self._restoring:
            self.send("focus_input");return
        if self.data.get("focused_field")!=name:raise RegistrationActionError("input_not_ready")
        self._intent("fill_"+name)
        self.ui.paste_staged(value)
        self.data["ack"][name] = True
        self._save()
        self._blur_after_input(name)

    @ui_action
    def _blur_after_input(self,name):
        attempts=self.data.setdefault("blur_attempts",{}).get(name,0)
        if attempts>=3: raise RegistrationActionError("input_blur_not_confirmed")
        self.data["blur_attempts"][name]=attempts+1
        self._save()
        time.sleep(1)
        page=self._observe()
        if page.username_taken:return  # Let the StateChart return and retry the nickname.
        self.ui.tap_element(page.blur_target(),page.frame)
        self.data.setdefault("blurred",{})[name]=True
        self._save()

    def _fill_username(self, event=None): self._fill("username","Nom d'utilisateur",self.inputs.username)
    def _fill_email(self, event=None): self._fill("email","Adresse email",self.inputs.email)
    def _fill_password(self, event=None): self._fill("password","Mot de passe",self.inputs.password)

    def _prepare_empty_field(self,name):
        attempts=self.data.setdefault("input_retries",{}).get(name,0)
        if attempts>=3:raise RegistrationActionError(name+"_input_not_applied")
        self.data["input_retries"][name]=attempts+1
        self.data["intents"].pop("fill_"+name,None)
        self.data["ack"].pop(name,None)
        self.data.get("blurred",{}).pop(name,None)
        self.data.get("blur_attempts",{}).pop(name,None)
        self.data.setdefault("empty_field_reads",{})[name]=0
        self._save()

    def _prepare_empty_username(self,event=None):self._prepare_empty_field("username")
    def _prepare_empty_email(self,event=None):self._prepare_empty_field("email")
    def _prepare_empty_code(self,event=None):self._prepare_empty_field("code")

    def _checkbox_value(self, page, prefix, ending):
        target = page.checkbox(prefix,ending)
        def read_color():
            ok,rgb=self.device.pick_color(round(target.x+5),round(target.y+15))
            if not ok:raise RegistrationActionError("checkbox_color_unavailable")
            return tuple(int(rgb[key]) for key in ("red","green","blue"))
        r,g,b=self._read("checkbox",read_color)
        return target, g-r>35 and b-r>35

    @ui_action
    def _set_checkbox(self, prefix, ending, wanted):
        # A set operation is retried only after a fresh observation proves the actual value differs.
        for attempt in range(2):
            page = self.page if attempt == 0 and self.page is not None else self._observe()
            # A delayed navigation can overtake this entry action. Leave the
            # screen event to reconcile it; never click old form coordinates.
            if page.kind != "form": return False
            box,current = self._checkbox_value(page,prefix,ending)
            if current == wanted: return True
            if attempt == 1: raise RegistrationActionError("checkbox_not_confirmed")
            self.ui.tap_element(box,page.frame)
            time.sleep(.3)

    def _accept_terms(self, event=None):
        if not self._set_checkbox("En t'inscrivant","et avoir au moins 18 ans.",True): return
        self.data["terms_checked"] = True
        self._save()

    def _disable_marketing(self, event=None):
        if not self._set_checkbox("Je souhaite recevoir","de Vinted.",False): return
        self.data["marketing_disabled"] = True
        self._save()

    def submission_email_confirmed(self,page):
        # The paste receipt is authoritative. OCR only detects an empty field;
        # do not compare account text that OCR may distort, split or conceal.
        return (bool(self.data["ack"].get("email"))
                and bool(self.data.get("blurred",{}).get("email"))
                and not page.has("Adresse email"))

    def submission_username_confirmed(self,page):
        return (bool(self.data["ack"].get("username"))
                and bool(self.data.get("blurred",{}).get("username"))
                and not page.has("Nom d'utilisateur"))

    @ui_action
    def _submit_form(self, event=None, *, retry=False):
        if self._restoring and self.data.get("registration_submit_ack") and not retry:return
        if self.data["intents"].get("submit_registration") and not retry: return
        # Missing intent proves dispatch never began; fresh OCR may retry validation.
        if self._restoring and not retry:self._observe()
        if self.page.kind != "form" or not (self.submission_username_confirmed(self.page) and self.submission_email_confirmed(self.page)):
            raise RegistrationActionError("form_identity_not_confirmed")
        if not self.data["ack"].get("password"): raise RegistrationActionError("password_outcome_unknown",outcome_unknown=True)
        if not (self.data.get("terms_checked") and self.data.get("marketing_disabled")):
            raise RegistrationActionError("form_terms_not_confirmed")
        target = self.page.target("Continuer",lower_half=True)
        if not self.page.unobscured(target): raise RegistrationActionError("submit_button_obscured")
        if retry:self.data["intents"].pop("submit_registration",None)
        self._intent("submit_registration")
        self.ui.tap_element(target,self.page.frame)
        self.data["registration_submit_ack"] = True
        self.data["submit_not_before"]=time.time()+15
        self.data["submit_form_observations"]=0
        self._save()

    def retry_submit_ready(self,page):
        if self.data.get("submit_retries",0)>=2:return False
        valid=(self.data.get("registration_submit_ack") and page.kind=="form"
               and self.form_confirmed(page) and not self.edit_menu_visible(page))
        if not valid:
            self.data["submit_form_observations"]=0
            return False
        self.data["submit_form_observations"]=self.data.get("submit_form_observations",0)+1
        return self.data["submit_form_observations"]>=2 and time.time()>=self.data.get("submit_not_before",0)

    def _retry_submit(self,event=None):
        page=self._observe()
        if page.kind!='form' or not self.form_confirmed(page):return
        count=self.data.get("submit_retries",0)
        if count>=2:return
        self.data["submit_retries"]=count+1
        self._save()
        self._submit_form(retry=True)

    def _fetch_code(self, event=None):
        if self.data.get("code"): return self.data["code"]
        return wait_for_code(self.inputs.code_url,timeout=self._remaining(),poll_interval=10)

    def _fill_code(self, event=None):
        self._fill("code","Saisis le code de vérification ici",self.data["code"])

    def _dismiss_field_menu(self,event=None):
        self._blur_after_input(self.state.removeprefix("register_").removesuffix("_focus"))
        if self.state.endswith("_focus"):
            self._observe();self.send("refocus")

    def _dismiss_code_menu(self, event=None):
        self._blur_after_input("code")
        if self.state=="verify_focus":
            self._observe();self.send("refocus")

    @ui_action
    def _submit_code(self, event=None, *, retry=False):
        if self.data["intents"].get("submit_code") and not retry: return
        # A prior OCR guard is not a current tap target. Re-observe immediately
        # before dispatch, including retries after an acknowledged missed tap.
        self._observe()
        if self.page_post(self.page): return
        if self.page_rejected(self.page): raise RegistrationActionError(self.page.kind)
        if self.page.kind!="verification" or not self.code_visible(self.page):
            if retry:
                self.data["code_submit_observations"]=0
                return
            raise RegistrationActionError("verification_code_not_confirmed")
        target = self.page.target("Vérifier")
        if not self.page.unobscured(target): raise RegistrationActionError("verify_button_obscured")
        if retry:
            count=self.data.get("code_submit_retries",0)
            if count>=2:return
            self.data["code_submit_retries"]=count+1
            self.data["intents"].pop("submit_code",None)
        self.data["code_submit_ack"] = False
        self._intent("submit_code")
        self.ui.tap_element(target,self.page.frame)
        # This confirms only the input request, not server verification success.
        self.data["code_submit_ack"] = True
        self.data["code_submit_not_before"] = time.time()+CODE_SUBMIT_RETRY_WAIT
        self.data["code_submit_observations"] = 0
        self._save()

    def retry_code_submit_ready(self,page):
        valid=(self.data.get("code_submit_ack") and page.kind=="verification"
               and self.code_visible(page))
        if not valid:
            self.data["code_submit_observations"]=0
            return False
        if self.data.get("code_submit_retries",0)>=2:return False
        self.data.setdefault("code_submit_not_before",time.time()+CODE_SUBMIT_RETRY_WAIT)
        self.data["code_submit_observations"]=self.data.get("code_submit_observations",0)+1
        return self.data["code_submit_observations"]>=2 and time.time()>=self.data["code_submit_not_before"]

    def _retry_code_submit(self,event=None):
        self._submit_code(retry=True)

    def _dismiss_save(self, event=None):
        count = self.data.get("save_popup_attempts",0)
        if count >= 3: raise RegistrationActionError("save_popup_not_dismissed")
        self.data["save_popup_pending"] = True
        self.data["save_popup_attempts"] = count+1
        self._save()
        self._tap("Plus tard")
        if self.state.endswith("_focus"):
            self._observe();self.send("refocus")

    def _continue_tracking(self, event=None):
        if self._observe().kind != "tracking_prompt":return
        if self.data.get("tracking_continue_intent"):return
        target=self.page.tracking_continue
        self.data["tracking_continue_intent"]=True
        self._intent("tracking_continue")
        self.ui.tap_element(target,self.page.frame)

    def _accept_cookies(self, event=None):
        if self._observe().kind == "cookies": self._tap("Accepter tout")

    def _close_onboarding(self, event=None):
        if self._observe().kind != "onboarding": return
        count = self.data.get("welcome_attempts",0)
        if count >= 3: raise RegistrationActionError("onboarding_retry_exhausted")
        self.data["welcome_attempts"] = count+1
        self.data["welcome_next_attempt"] = time.time()+2
        self._save()
        target=self.page.onboarding_close
        if target is not None:self.ui.tap_element(target,self.page.frame)
        else:self._tap("X")

    def _open_profile(self, event=None):
        if self._observe().kind == "home": self._tap("Profil")

    @read_operation("profile")
    def _backup_precheck(self, event=None):
        for attempt in range(3):
            page=self._observe()
            if page.kind=="profile":break
            if attempt==2:raise RegistrationActionError("profile_identity_not_confirmed")
            time.sleep(.5)
        self.device.app_state.check_current_state(BUNDLE_ID,expected_idfv=self.data["registration_idfv"],timeout=self._remaining())
        return True

    def _submit_backup(self, event=None):
        self.device.apps.stop(BUNDLE_ID)
        time.sleep(3)
        self.data.pop("backup_completed_operation",None)
        self._intent("backup")
        operation = self.device.app_state.backup(BUNDLE_ID,display_name=self.inputs.username,note=self._note())
        self.data["backup_operation_id"] = operation["operation_id"]
        self._save()
        self.send("backup_dispatched")

    @read_operation("identity")
    def _discard_precheck(self,event=None):
        return self.device.app_state.check_current_state(BUNDLE_ID,
            expected_idfv=self.data["registration_idfv"],timeout=self._remaining())

    def _submit_discard(self,event=None):
        self.device.apps.stop(BUNDLE_ID)
        time.sleep(3)
        self.data.pop("discard_completed_operation",None)
        self._intent("discard_reset")
        operation=self.device.app_state.discard_and_reset(BUNDLE_ID,self.data["registration_idfv"])
        self.data["discard_operation_id"]=operation["operation_id"]
        self._save();self.send("discard_dispatched")

    @read_operation("operation_wait")
    def _wait_discard(self,event=None):
        return self.device.app_state.wait_discard_and_reset(self._operation_for_wait("discard"),
            bundle_id=BUNDLE_ID,expected_idfv=self.data["registration_idfv"],timeout=self._remaining(),
            on_completed=lambda record:self._remember_completed_operation("discard",record))

    @read_operation("operation_wait")
    def _wait_backup(self, event=None):
        operation_id = self.data.get("backup_operation_id")
        if not operation_id: raise RegistrationActionError("backup_operation_id_unknown",outcome_unknown=True)
        return self.device.app_state.wait_backup(self._operation_for_wait("backup"),bundle_id=BUNDLE_ID,
            expected_idfv=self.data["registration_idfv"],display_name=self.inputs.username,note=self._note(),timeout=self._remaining(),
            on_completed=lambda record:self._remember_completed_operation("backup",record))

    def _note(self):
        value = f"邮箱：{self.inputs.email}\n用户名：{self.inputs.username}\n密码：{self.inputs.password}"
        if self.inputs.phone and self.data.get("phone_used") is True: value += f"\n手机号：{self.inputs.phone}"
        return value
