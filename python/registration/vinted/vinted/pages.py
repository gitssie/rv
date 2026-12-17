"""Pure predicates over one ZXTouch OCR observation. No input or screenshots."""
from dataclasses import dataclass
from difflib import SequenceMatcher
from functools import cached_property
import unicodedata
import re
from zxtouch.interaction import Element
from .labels import variants

def normalized(text):
    return "".join(c for c in unicodedata.normalize("NFKD",text.casefold()) if c.isalnum())


def one_edit(left,right):
    if left==right: return True
    if min(len(left),len(right))<6 or abs(len(left)-len(right))>1: return False
    return sum(max(i2-i1,j2-j1) for tag,i1,i2,j1,j2 in
               SequenceMatcher(None,left,right,autojunk=False).get_opcodes() if tag!="equal")<=1


def same_text(left,right):
    return one_edit(normalized(left),normalized(right))


KEYBOARD = {"ABC", "DEF", "GHI", "JKL", "MNO", "TUV", "WXYZ", "espace", "suivant", "space", "next", "123", "return", "done"}


class PageError(RuntimeError):
    def __init__(self,code):
        super().__init__(code)
        self.error_code=code


def keyword_cues(elements):
    words=[]
    for element in elements:
        text=''.join(c for c in unicodedata.normalize('NFKD',element.text.casefold())
                     if not unicodedata.combining(c))
        words.extend(word.replace('rn','m').replace('0','o')
                     for word in re.findall(r'[a-z0-9]+',text))

    def mentions(*stems):
        for word in words:
            for stem in stems:
                if word.startswith(stem):return True
                if min(len(word),len(stem))<5 or abs(len(word)-len(stem))>1:continue
                edits=sum(max(i2-i1,j2-j1) for tag,i1,i2,j1,j2 in
                          SequenceMatcher(None,word,stem,autojunk=False).get_opcodes() if tag!='equal')
                if edits<=1:return True
        return False
    return mentions


@dataclass(frozen=True)
class Page:
    frame: dict
    elements: tuple
    email: str
    username: str
    revision: int | None = None

    @property
    def labels(self):
        return {e.text for e in self.elements}

    @cached_property
    def joined_labels(self):
        """OCR may split a static label into adjacent boxes on one visual row."""
        words=[element for element in self.elements if normalized(element.text)]
        joined=[]
        for first in words:
            parts=[first]
            for _ in range(5):
                last=parts[-1]
                neighbors=[element for element in words
                    if element.x>last.x and
                    -.1*min(element.height,last.height)<=element.x-(last.x+last.width)<=.75*min(element.height,last.height) and
                    abs((element.y+element.height/2)-(first.y+first.height/2))<=.6*max(element.height,first.height)]
                if not neighbors:break
                next_element=min(neighbors,key=lambda element:element.x)
                parts.append(next_element)
                left=min(element.x for element in parts);top=min(element.y for element in parts)
                right=max(element.x+element.width for element in parts)
                bottom=max(element.y+element.height for element in parts)
                joined.append(Element(' '.join(element.text for element in parts),left,top,right-left,bottom-top))
        return tuple(joined)

    def has(self,text):
        return any(same_text(e.text,label) for e in (*self.elements,*self.joined_labels) for label in variants(text))

    def has_value(self,value):
        if not value: return False
        expected="".join(value.casefold().split())
        return any("".join(e.text.casefold().split())==expected for e in self.elements)

    def resembles_value(self,value):
        if not value: return False
        expected="".join(value.casefold().split())
        return any(one_edit("".join(e.text.casefold().split()),expected) for e in self.elements)

    def all(self,*texts):
        return all(self.has(text) for text in texts)

    def starts(self,prefix):
        prefixes=[normalized(label) for label in variants(prefix)]
        return any(one_edit(normalized(e.text)[:len(label)],label) for e in (*self.elements,*self.joined_labels) for label in prefixes)

    @cached_property
    def notice_windows(self):
        texts=[normalized(element.text) for element in self.elements if normalized(element.text)]
        return tuple(''.join(texts[index:index+size]) for index in range(len(texts))
                     for size in range(1,min(6,len(texts)-index)+1))

    def notice(self,text,*,prefix=False):
        """Read-only known copy can wrap across rows; never use it as a tap box."""
        return any(one_edit(window[:len(label)] if prefix else window,label)
                   for label in map(normalized,variants(text)) for window in self.notice_windows)

    @cached_property
    def verification_heading_regions(self):
        # A split heading can contain the word "Verify". Its fragments are not
        # the action button, even if OCR gives that word its own text box.
        elements=[element for element in self.elements if normalized(element.text)]
        labels=tuple(map(normalized,variants("Vérifie ton adresse e-mail")))
        regions=[]
        for index in range(len(elements)):
            for size in range(1,min(6,len(elements)-index)+1):
                parts=elements[index:index+size]
                if not any(one_edit(''.join(normalized(e.text) for e in parts),label) for label in labels):continue
                left=min(e.x for e in parts);top=min(e.y for e in parts)
                right=max(e.x+e.width for e in parts);bottom=max(e.y+e.height for e in parts)
                regions.append(Element('',left,top,right-left,bottom-top))
        return tuple(regions)

    def account_blocked(self):
        titles=[normalized(text) for text in variants("Ton compte est bloqué")]
        texts=[normalized(e.text) for e in self.elements if e.text.strip()]
        # OCR may split the heading across adjacent boxes. Only short windows
        # are compared, so a word buried in body text cannot match a heading.
        candidates=["".join(texts[i:i+size]) for i in range(len(texts)) for size in range(1,7)]
        candidates=[text for text in candidates if not any(word in text for word in
            ("debloqu","unblocked","notblocked","isntblocked","nolongerblocked"))]
        if any(one_edit(candidate,title) for candidate in candidates for title in titles):return True
        # Several OCR errors require independent page evidence. Session/IP
        # blocks and ordinary inbox/wallet navigation must not suffice alone.
        controls=sum(self.has(label) for label in (
            "Se déconnecter","Accéder à la messagerie","Accéder au porte-monnaie"))
        return controls>=2 and any(
            abs(len(candidate)-len(title))<=5 and
            SequenceMatcher(None,candidate,title,autojunk=False).ratio()>=.82
            for candidate in candidates for title in titles)

    @cached_property
    def email_taken(self):
        # Read warning subjects and rejection cues together, including wrapped
        # OCR. Field labels from the rest of the form are not rejection proof.
        for text in self.notice_windows:
            if any(other in text for other in ('utilisateur','utillsateur','username','usernarne','password','motdepasse')):
                continue
            if not any(subject in text for subject in ('email','emaii','adressemail','mailaddress')):
                continue
            if any(marker in text for marker in ('deja','already','existe')) and any(
                    marker in text for marker in ('utilis','enregistr','existe','registered','taken','used','inuse')):
                return True
        return False

    @cached_property
    def username_taken(self):
        if self.email_taken:return False
        texts=[normalized(e.text).removeprefix("o") for e in self.elements]
        combined="".join(texts)
        if not any(marker in combined for marker in ("dej","exis","alread","tak","used")):
            return False
        if self.notice("Ce nom d'utilisateur existe déjà sur Vinted"):return True
        targets=[normalized(text) for text in variants("Ce nom d'utilisateur existe déjà sur Vinted")]
        return any(abs(len(candidate)-len(target))<=max(4,len(target)*.15)
                   and SequenceMatcher(None,candidate,target,autojunk=False).ratio()>=.86
                   for i in range(len(texts)) for size in (1,2,3)
                   for candidate in ("".join(texts[i:i+size]),) for target in targets)

    @property
    def back_target(self):
        width,height=self.frame["width"],self.frame["height"]
        targets=[e for e in self.elements if e.text.strip().casefold() in ("6","<","‹","←","-","back","retour")
                 and e.x<width*.15 and height*.05<e.y<height*.12]
        if len(targets)!=1:raise PageError("target_not_unique")
        return targets[0]

    @property
    def taken_email_back_target(self):
        return self._rejected_form_back_target(self.kind=="email_taken")

    @property
    def taken_username_back_target(self):
        return self._rejected_form_back_target(self.username_taken)

    def _rejected_form_back_target(self,rejected):
        if not rejected:raise PageError("target_not_unique")
        try:
            return self.back_target
        except PageError:
            pass
        width,height=self.frame["width"],self.frame["height"]
        headings=[e for e in self.elements if normalized(e.text) in ("inscristoi","signup")
                  and .05*height < e.y < .12*height
                  and abs(e.x+e.width/2-width/2)<.08*width]
        if len(headings)!=1:
            raise PageError("target_not_unique")
        heading=headings[0]
        if any(e.x<.15*width and abs(e.y-heading.y)<heading.height for e in self.elements):
            raise PageError("target_not_unique")
        # OCR can omit the chevron. Use the verified form navigation row,
        # anchored to its centered title and the observed left control inset.
        return Element("Retour",.058*width,heading.y,.035*width,heading.height)

    @cached_property
    def human_verification(self):
        # Match independent semantic cues, not a whole localized sentence.
        # Strip accents while preserving word boundaries; OCR boxes may wrap.
        mentions=keyword_cues(self.elements)

        robot_confirmation=(mentions('confirm','verifi') and
                            mentions('pas') and mentions('robot','unrobot'))
        return robot_confirmation or (mentions('human','humain') and
                mentions('slide','drag','swipe','gliss','deplac') and
                mentions('right','droite'))

    @cached_property
    def tracking_prompt(self):
        mentions=keyword_cues(self.elements)
        return (mentions('personnalis', 'personaliz', 'personalised')
                and mentions('suivi', 'tracking')
                and mentions('accept', 'allow'))

    @property
    def tracking_continue(self):
        if not self.tracking_prompt:raise PageError("tracking_prompt_missing")
        width,height=self.frame['width'],self.frame['height']
        candidates=[e for e in self.elements
            if .75*height < e.y < .97*height
            and abs(e.x+e.width/2-width/2)<.2*width
            and any(SequenceMatcher(None,normalized(e.text),label,autojunk=False).ratio()>=.75
                    for label in ('continuer','continue'))]
        if len(candidates)!=1:raise PageError("target_not_unique")
        return candidates[0]

    @cached_property
    def kind(self):
        labels=self.labels
        # An overlay must take precedence over any underlying registration form.
        if self.human_verification:
            return "human_verification"
        if self.account_blocked():
            return "account_blocked"
        if (self.has("Ta session a été bloquée") and
                (self.starts("ou automatisée liée à ton adresse IP") or
                 self.starts("Désactiver ton VPN") or self.starts("Adresse IP"))):
            return "ip_blocked"
        if self.all("Plus tard","Enregistrer le mot de passe"): return "save_password"
        if self.email_taken:
            return "email_taken"
        if self.username_taken:return "validation_error"
        if any(any(word in normalized(text) for word in ("dejautilise", "existedeja", "incorrect", "alreadyinuse", "alreadytaken", "alreadyregistered", "invalidcode")) for text in labels): return "validation_error"
        if self.has("Voir mes annonces"):
            # Own-profile marker plus a displayed name is sufficient; OCR is
            # not an authoritative character-for-character account readback.
            navigation={"profil","accueil","dressing","avis","parametres","messages","favoris",
                        "profile","home","wardrobe","reviews","settings","inbox","favourites","favorites","balance","about"}
            names=[e.text.strip() for e in self.elements if e.text.strip()
                   and not any(c.isspace() for c in e.text.strip())
                   and any(c.isalpha() for c in e.text)
                   and normalized(e.text) not in navigation]
            known_name=bool(self.username) and any(''.join(e.text.split()).casefold()==self.username.casefold()
                                                  for e in self.elements)
            return "profile" if names or known_name else "profile_uncertain"
        if self.tracking_prompt: return "tracking_prompt"
        if self.has("Accepter tout"): return "cookies"
        if self.has("Ajouter un article") and (self.all("Ta communauté","t'attend !") or
                                              self.notice("Ta communauté t'attend !")): return "onboarding"
        if self.all("Profil","Rechercher un article ou un membre"): return "home"
        phone_security=(self.notice("Ajoute un numéro de téléphone pour sécuriser ton compte")
                        and self.notice("Ajouter mon numéro de téléphone"))
        if phone_security or self.notice("Numéro de téléphone") or self.notice("Vérifie ton numéro de téléphone"): return "phone_required"
        verification_heading=self.notice("Vérifie ton adresse e-mail")
        verification_copy=(self.has("Saisis le code de vérification ici") or
                           self.notice("à cette adresse e-mail :") or
                           self.notice("Saisis le code de vérification",prefix=True))
        if ((bool(self._target_values("Vérifier")) and (verification_heading or verification_copy or
                any(len("".join(text.split()))==6 and "".join(text.split()).isascii() and "".join(text.split()).isdigit() for text in labels)))
                or (verification_heading and verification_copy)):
            return "verification"
        if self.all("S'inscrire sur Vinted","J'ai déjà un compte"): return "welcome"
        if self.has("Continuer avec une adresse e-mail"): return "email_choice"
        username_present=self.has("Nom d'utilisateur")
        email_placeholder=self.has("Adresse email")
        password_present=self.has("Mot de passe")
        email_present=self.has("Adresse email") or any("@" in text for text in labels)
        field_count=sum((username_present,email_placeholder,password_present))
        signup_copy=(self.starts("En t'inscrivant") and
                     (field_count>0 or self.starts("Je souhaite recevoir")))
        if signup_copy or (self.has("Inscris-toi") and field_count>=2):return "form"
        if ((username_present and email_present and self.has("Mot de passe")) or
                (self.has("Continuer") and ((self.has("Mot de passe") and (username_present or email_present))
                 or self.starts("En t'inscrivant") or email_present))):
            return "form"
        if self.onboarding_close is not None: return "onboarding"
        return "unknown"

    @property
    def onboarding_close(self):
        width,height=self.frame["width"],self.frame["height"]
        closes=[e for e in self.elements if e.text.strip().casefold() in {"x","×","✕","close","fermer"}
                and e.x>=width*.75 and e.y<height*.2]
        # A corner close alone is insufficient: require body content and a
        # separate bottom action, and never treat a keyboard as an action.
        body=any(height*.2<e.y<height*.7 and len(e.text.strip())>5 for e in self.elements)
        action=any(e.y>=height*.75 and len(e.text.strip())>5 for e in self.elements)
        return closes[0] if len(closes)==1 and body and action and not self.keyboard_visible else None

    def _target_values(self,text,*,lower_half=False):
        labels={normalized(label) for label in variants(text)}
        elements=(*self.elements,*self.joined_labels)
        if normalized(text) in {normalized(label) for label in variants("Vérifier")}:
            def heading_fragment(element):
                for heading in self.verification_heading_regions:
                    width=max(0,min(element.x+element.width,heading.x+heading.width)-max(element.x,heading.x))
                    height=max(0,min(element.y+element.height,heading.y+heading.height)-max(element.y,heading.y))
                    if width*height>=.8*element.width*element.height:return True
                return False
            elements=tuple(element for element in elements if not heading_fragment(element))
        exact=[e for e in elements if normalized(e.text) in labels and
               (not lower_half or e.y>self.frame["height"]*.5)]
        values = exact or [e for e in elements if any(one_edit(normalized(e.text),label) for label in labels) and
                  (not lower_half or e.y > self.frame["height"] * .5)]
        return values

    def target(self, text, *, lower_half=False):
        values=self._target_values(text,lower_half=lower_half)
        # Preserve ambiguity between original OCR targets. Only deduplicate a
        # merged representation of the same region, never two raw matches.
        regions=[element for element in self.elements if element in values]
        if len(regions)>1:raise PageError("target_not_unique")
        for element in self.joined_labels:
            if element not in values:continue
            def same_region(other):
                width=max(0,min(element.x+element.width,other.x+other.width)-max(element.x,other.x))
                height=max(0,min(element.y+element.height,other.y+other.height)-max(element.y,other.y))
                return width*height>=.8*min(element.width*element.height,other.width*other.height)
            if not any(same_region(other) for other in regions):regions.append(element)
        if len(regions)!=1:raise PageError("target_not_unique")
        return regions[0]

    def target_ready(self,text,*,lower_half=False):
        try: return self.unobscured(self.target(text,lower_half=lower_half))
        except PageError: return False

    @property
    def keyboard_visible(self):
        lower=[e for e in self.elements if e.y>self.frame["height"]*.45]
        known={normalized(key) for key in KEYBOARD|{"retour","terminé"}}
        named={normalized(e.text) for e in lower if normalized(e.text) in known}
        keys={e.text.casefold() for e in lower if len(e.text)==1 and e.text.isascii() and e.text.isalnum()}
        return len(named)>=2 or len(keys)>=6

    def blur_target(self):
        from zxtouch.interaction import Element
        width,height=self.frame["width"],self.frame["height"]
        for fraction in (.25,.32,.39):
            box=Element("blur-background",width*.015,height*fraction,width*.025,height*.025)
            overlaps=any(box.x<e.x+e.width and box.x+box.width>e.x and
                         box.y<e.y+e.height and box.y+box.height>e.y for e in self.elements)
            if not overlaps and self.unobscured(box): return box
        raise PageError("blur_target_unavailable")

    def unobscured(self, element):
        keyboard = [e for e in self.elements if normalized(e.text) in {normalized(key) for key in KEYBOARD}]
        top = min((e.y - e.height * .5 for e in keyboard), default=self.frame["height"])
        return element.y + element.height < top

    def checkbox(self, prefix, ending):
        from zxtouch.interaction import Element
        if prefix=="En t'inscrivant":
            # The terms link is a stable anchor even when OCR splits the age
            # declaration. Its line lies beside the terms checkbox.
            keywords=[normalized(label) for label in variants("Conditions d'utilisation")]
            def contains_keyword(text):
                value=normalized(text)
                return any(keyword in value or any(
                    one_edit(value[i:i+length],keyword)
                    for length in (len(keyword)-1,len(keyword),len(keyword)+1)
                    for i in range(max(0,len(value)-length+1))) for keyword in keywords)
            anchors=[e for e in self.elements if contains_keyword(e.text)]
            if len(anchors)>1:raise PageError("checkbox_text_not_unique")
            if anchors:
                anchor=anchors[0]
                box=Element("checkbox",self.frame["width"]*.072-15,anchor.y+anchor.height/2-15,30,30)
                if not self.unobscured(box):raise PageError("checkbox_obscured")
                return box
        # OCR can split a visual line into several boxes ("18", "years",
        # "old."). Join only boxes on the same baseline, in reading order.
        lines=[]
        for element in sorted(self.elements,key=lambda e:e.y+e.height/2):
            center=element.y+element.height/2
            if lines and abs(center-lines[-1][0].y-lines[-1][0].height/2)<=max(element.height,lines[-1][0].height)*.5:
                lines[-1].append(element)
            else:lines.append([element])
        text_lines=[]
        for line in lines:
            x=min(e.x for e in line);y=min(e.y for e in line)
            text_lines.append(Element(' '.join(e.text for e in sorted(line,key=lambda e:e.x)),x,y,
                max(e.x+e.width for e in line)-x,max(e.y+e.height for e in line)-y))
        prefixes=[normalized(label) for label in variants(prefix)]
        suffixes=[normalized(label) for label in variants(ending)]
        starts = [e for e in text_lines if any(one_edit(normalized(e.text)[:len(label)],label) for label in prefixes)]
        ends = [e for e in text_lines if any(len(normalized(e.text))>=len(suffix)-1 and
                one_edit(normalized(e.text)[-len(suffix):],suffix) for suffix in suffixes)]
        if len(starts)==1:
            ends=[e for e in ends if e.y>=starts[0].y]
        if len(starts) != 1 or len(ends) != 1 or ends[0].y < starts[0].y:
            raise PageError("checkbox_text_not_unique")
        x = self.frame["width"] * .072
        y = (starts[0].y + ends[0].y + ends[0].height) / 2
        box = Element("checkbox", x-15, y-15, 30, 30)
        if not self.unobscured(box): raise PageError("checkbox_obscured")
        return box
