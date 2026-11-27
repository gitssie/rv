"""Pure predicates over one ZXTouch OCR observation. No input or screenshots."""
from dataclasses import dataclass
from difflib import SequenceMatcher
from functools import cached_property
import unicodedata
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

    def has(self,text):
        return any(same_text(e.text,label) for e in self.elements for label in variants(text))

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
        return any(one_edit(normalized(e.text)[:len(label)],label) for e in self.elements for label in prefixes)

    def account_blocked(self):
        titles=[normalized(text) for text in variants("Ton compte est bloqué")]
        texts=[normalized(e.text) for e in self.elements if e.text.strip()]
        # OCR may split the heading across adjacent boxes. Only short windows
        # are compared, so a word buried in body text cannot match a heading.
        candidates=["".join(texts[i:i+size]) for i in range(len(texts)) for size in (1,2,3)]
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
    def username_taken(self):
        texts=[normalized(e.text).removeprefix("o") for e in self.elements]
        combined="".join(texts)
        if not any(marker in combined for marker in ("dej","exis","alread","tak","used")):
            return False
        targets=[normalized(text) for text in variants("Ce nom d'utilisateur existe déjà sur Vinted")]
        return any(abs(len(candidate)-len(target))<=max(4,len(target)*.15)
                   and SequenceMatcher(None,candidate,target,autojunk=False).ratio()>=.86
                   for i in range(len(texts)) for size in (1,2,3)
                   for candidate in ("".join(texts[i:i+size]),) for target in targets)

    @property
    def back_target(self):
        width,height=self.frame["width"],self.frame["height"]
        targets=[e for e in self.elements if e.text.strip().casefold() in ("6","<","‹","←","back","retour")
                 and e.x<width*.15 and height*.05<e.y<height*.12]
        if len(targets)!=1:raise PageError("target_not_unique")
        return targets[0]

    @property
    def kind(self):
        labels=self.labels
        if self.account_blocked():
            return "account_blocked"
        if (self.has("Ta session a été bloquée") and
                (self.starts("ou automatisée liée à ton adresse IP") or
                 self.starts("Désactiver ton VPN") or self.starts("Adresse IP"))):
            return "ip_blocked"
        if self.all("Plus tard","Enregistrer le mot de passe"): return "save_password"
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
            return "profile" if names else "profile_uncertain"
        if self.has("Accepter tout"): return "cookies"
        if self.all("Ta communauté","t'attend !","Ajouter un article"): return "onboarding"
        if self.all("Profil","Rechercher un article ou un membre"): return "home"
        if self.has("Numéro de téléphone") or self.has("Vérifie ton numéro de téléphone"): return "phone_required"
        if self.has("Vérifier") and (self.has("Saisis le code de vérification ici") or
                self.has("à cette adresse e-mail :") or self.starts("Saisis le code de vérification") or
                any(len("".join(text.split()))==6 and "".join(text.split()).isascii() and "".join(text.split()).isdigit() for text in labels)):
            return "verification"
        if self.all("S'inscrire sur Vinted","J'ai déjà un compte"): return "welcome"
        if self.has("Continuer avec une adresse e-mail"): return "email_choice"
        username_present=self.has("Nom d'utilisateur")
        email_present=self.has("Adresse email") or any("@" in text for text in labels)
        if ((username_present and email_present and self.has("Mot de passe")) or
                (self.has("Continuer") and ((self.has("Mot de passe") and (username_present or email_present))
                 or self.starts("En t'inscrivant") or email_present))):
            return "form"
        if self.has("Numéro de téléphone") or self.has("Vérifie ton numéro de téléphone"): return "phone_required"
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

    def target(self, text, *, lower_half=False):
        labels={normalized(label) for label in variants(text)}
        exact=[e for e in self.elements if normalized(e.text) in labels and
               (not lower_half or e.y>self.frame["height"]*.5)]
        values = exact or [e for e in self.elements if any(one_edit(normalized(e.text),label) for label in labels) and
                  (not lower_half or e.y > self.frame["height"] * .5)]
        if len(values) != 1: raise PageError("target_not_unique")
        return values[0]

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
