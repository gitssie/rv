"""French/English UI labels shared by OCR predicates and click targets.

These aliases apply only to interface copy, never account values or codes.
"""

LABELS = {
    "Inscris-toi": ("Sign up", "Create an account"),
    "Vérifie ton adresse e-mail": ("Verify your email address", "Verify your email"),
    "Ta communauté t'attend !": ("Your community is waiting!", "Your community awaits!"),
    "S'inscrire sur Vinted": ("Sign up for Vinted", "Join Vinted"),
    "J'ai déjà un compte": ("I already have an account", "Already have an account"),
    "Continuer avec une adresse e-mail": ("Continue with email", "Continue with e-mail", "Sign up with email"),
    "Nom d'utilisateur": ("Username",),
    "Adresse email": ("Email", "Email address", "E-mail address"),
    "Mot de passe": ("Password",),
    "Continuer": ("Continue",),
    "En t'inscrivant": ("By signing up", "By registering"),
    "Conditions d'utilisation": ("Conditions générales d'utilisation", "Vinted's Terms & Conditions", "Terms & Conditions"),
    "et avoir au moins 18 ans.": ("and am at least 18 years old.", "and are at least 18 years old.", "at least 18 years old.", "18 years old or older."),
    "Je souhaite recevoir": ("I'd like to receive", "I would like to receive", "I want to receive"),
    "de Vinted.": ("from Vinted.", "Vinted via email.", "Vinted by email."),
    "Saisis le code de vérification ici": ("Please enter verification code here", "Enter verification code here", "Enter the verification code here", "Enter verification code", "Enter the code"),
    "Saisis le code de vérification": ("Enter the verification code", "Enter verification code"),
    "à cette adresse e-mail :": ("to this email address:", "to this e-mail address:"),
    "Vérifier": ("Verify",),
    "Plus tard": ("Not now", "Later", "Maybe later"),
    "Enregistrer le mot de passe": ("Save password", "Save Password?", "Save your password"),
    "Accepter tout": ("Accept all",),
    "Ta communauté": ("Your community",),
    "t'attend !": ("is waiting!", "awaits!"),
    "Ajouter un article": ("List an item", "Upload an item"),
    "Profil": ("Profile",),
    "Rechercher un article ou un membre": ("Search for items or members", "Search items or members", "Search for an item or member"),
    "Voir mes annonces": ("View my listings", "See my listings"),
    "Numéro de téléphone": ("Phone number",),
    "Vérifie ton numéro de téléphone": ("Verify your phone number",),
    "Ajoute un numéro de téléphone pour sécuriser ton compte": ("Add a phone number to secure your account", "Add your phone number to secure your account"),
    "Ajouter mon numéro de téléphone": ("Add my phone number", "Add phone number"),
    "Ta session a été bloquée": ("Your session has been blocked", "Your session was blocked"),
    "Ton compte est bloqué": ("Your account is blocked", "Your account has been blocked"),
    "Ce nom d'utilisateur existe déjà sur Vinted": ("Ce nom d'utilisateur est déjà utilisé", "Username already taken", "This username is already taken", "This username already exists on Vinted"),
    "Se déconnecter": ("Log out", "Sign out"),
    "Accéder à la messagerie": ("Go to inbox", "Access inbox"),
    "Accéder au porte-monnaie": ("Go to wallet", "Access wallet"),
    "ou automatisée liée à ton adresse IP": ("or automated activity linked to your IP address",),
    "Désactiver ton VPN": ("Disable your VPN", "Turn off your VPN"),
    "Adresse IP": ("IP address",),
    "suivant": ("Next",),
    "Coller": ("Paste",),
    "Copier": ("Copy",),
    "Sélectionner": ("Select", "Select All"),
}


def variants(text):
    return (text, *LABELS.get(text, ()))
